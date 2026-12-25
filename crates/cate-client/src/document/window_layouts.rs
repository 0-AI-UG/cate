//! How this client arranges the panels of each window. The document only has
//! which panels a window holds; every client keeps its own dock tree per
//! window, on its device. A panel the window has and the layout does not joins
//! it (where this client's own drop asked, else right after the panel before
//! it in the window's list); one the window no longer has leaves, and emptied
//! stacks and splits go. One that comes back while this client runs (an undo,
//! a refused edit, a runtime that lost it) returns to where it was. Splitting,
//! reordering and resizing in a window change only this, never the document,
//! and are not undoable.

use cate_model::{
    Axis, Batch, Dock, DockId, Document, Operation, PanelId, PlacementTarget, WindowId,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

/// The most last places of panels that are remembered.
const MAX_LEFT: usize = 256;

/// This client's dock tree of each window that has panels.
pub type WindowDocks = BTreeMap<WindowId, Dock>;

/// A panel that left a window, and the layout it was in.
#[derive(Clone)]
struct Left {
    panel: PanelId,
    window: WindowId,
    was: Dock,
}

#[derive(Clone, Default)]
pub(super) struct WindowLayouts {
    /// This client draws windows; one that does not keeps no layouts.
    arranging: bool,
    docks: Arc<WindowDocks>,
    /// What the device remembered of windows the document has not shown yet.
    saved: WindowDocks,
    /// Where this client's next edit puts a panel that joins a window.
    spots: BTreeMap<PanelId, (WindowId, PlacementTarget)>,
    left: VecDeque<Left>,
    ids: u64,
}

impl WindowLayouts {
    /// Starts arranging the document's windows, from what the device saved. A
    /// tree that is not well formed counts as none.
    pub(super) fn arrange(&mut self, saved: WindowDocks) {
        self.arranging = true;
        self.saved = saved;
        self.saved.retain(|_, dock| dock.is_valid());
    }

    pub(super) fn docks(&self) -> &Arc<WindowDocks> {
        &self.docks
    }

    /// The window whose layout has the stack or split `id`, or gets it with an
    /// edit being made.
    fn window_of(&self, id: &DockId) -> Option<&WindowId> {
        self.docks
            .iter()
            .find_map(|(window, dock)| dock.find(id).map(|_| window))
            .or_else(|| {
                self.spots.values().find_map(|(window, spot)| match spot {
                    PlacementTarget::Split {
                        new_stack, split, ..
                    } if id == new_stack || id == split => Some(window),
                    _ => None,
                })
            })
    }

    /// Does an edit that only changes how this client arranges a window:
    /// moving a panel within it, or resizing its splits. False when the edit
    /// is one for the document.
    pub(super) fn edit(&mut self, document: &Document, operation: &Operation) -> bool {
        let (window, dock) = match operation {
            Operation::MovePanel {
                id,
                target:
                    target @ (PlacementTarget::Tab { stack, .. } | PlacementTarget::Split { stack, .. }),
            } => {
                let Some(window) = self.window_of(stack).cloned() else {
                    return false;
                };
                if !document.window_panels(&window).contains(id) {
                    return false;
                }
                let dock = self.docks[&window].clone();
                (window, dock.placed(id, target))
            }
            Operation::SetSplitRatios { split, ratios } => {
                let Some(window) = self.window_of(split).cloned() else {
                    return false;
                };
                let dock = self.docks[&window].clone();
                (window, dock.resized(split, ratios))
            }
            _ => return false,
        };
        if let Some(dock) = dock
            && self.docks[&window] != dock
        {
            Arc::make_mut(&mut self.docks).insert(window, dock);
        }
        true
    }

    /// Turns a target that names a stack or split of this client's layout into
    /// the window it is in, and keeps the place for when the panel joins.
    pub(super) fn settle(&mut self, document: &Document, batch: &mut Batch) {
        for operation in &mut batch.operations {
            if self.edit(document, operation) {
                continue;
            }
            let (Operation::CreatePanel { id, target, .. } | Operation::MovePanel { id, target }) =
                operation
            else {
                continue;
            };
            let (PlacementTarget::Tab { stack, .. } | PlacementTarget::Split { stack, .. }) =
                target
            else {
                continue;
            };
            if let Some(window) = self.window_of(stack).cloned() {
                let spot = std::mem::replace(target, PlacementTarget::window(window.clone()));
                self.spots.insert(id.clone(), (window, spot));
            }
        }
    }

    /// Forgets the places of an edit that was not made.
    pub(super) fn forget_spots(&mut self) {
        self.spots.clear();
    }

    /// Follows the document. `current` once it is the runtime's: windows it
    /// does not have are then really gone.
    pub(super) fn sync(&mut self, document: &Document, current: bool) {
        if !self.arranging {
            return;
        }
        let mut next = WindowDocks::new();
        for (window, record) in &document.windows {
            let base = match self.docks.get(window) {
                Some(dock) => Some(dock.clone()),
                None => self.saved.remove(window),
            };
            if let Some(dock) = self.reconcile(window, &record.panels, base) {
                next.insert(window.clone(), dock);
            }
        }
        let gone: Vec<_> = self
            .docks
            .iter()
            .filter(|(window, _)| !document.windows.contains_key(*window))
            .map(|(window, dock)| (window.clone(), dock.clone()))
            .collect();
        for (window, was) in gone {
            for panel in was.clone().panels() {
                self.remember(panel, &window, &was);
            }
        }
        // A place is for the edit made right after it was asked for.
        self.spots.clear();
        if current {
            self.saved.clear();
        }
        if *self.docks != next {
            self.docks = Arc::new(next);
        }
    }

    fn forget(&mut self, panel: &PanelId, window: &WindowId) {
        self.left
            .retain(|left| left.panel != *panel || left.window != *window);
    }

    fn remember(&mut self, panel: &PanelId, window: &WindowId, was: &Dock) {
        self.forget(panel, window);
        if self.left.len() == MAX_LEFT {
            self.left.pop_front();
        }
        self.left.push_back(Left {
            panel: panel.clone(),
            window: window.clone(),
            was: was.clone(),
        });
    }

    /// The layout holding exactly `panels`, the window's list. Panels that join
    /// come in list order.
    fn reconcile(
        &mut self,
        window: &WindowId,
        panels: &[PanelId],
        base: Option<Dock>,
    ) -> Option<Dock> {
        let wanted: BTreeSet<_> = panels.iter().collect();
        let mut tree = base.clone();
        if let Some(was) = &base {
            for panel in was.panels().filter(|panel| !wanted.contains(panel)) {
                self.remember(panel, window, was);
                tree = tree.and_then(|dock| dock.without(panel));
            }
        }
        for (index, panel) in panels.iter().enumerate() {
            if tree
                .as_ref()
                .is_some_and(|dock| dock.stack_of(panel).is_some())
            {
                continue;
            }
            let spot = self
                .spots
                .get(panel)
                .filter(|(asked, _)| asked == window)
                .and_then(|(_, target)| tree.clone()?.placed(panel, target));
            let placed = spot.or_else(|| {
                let left = self
                    .left
                    .iter()
                    .find(|left| left.panel == *panel && left.window == *window)?;
                let was = left.was.clone();
                self.returned(tree.as_ref(), panel, &was)
            });
            self.forget(panel, window);
            tree = Some(match (placed, tree) {
                (Some(dock), _) => dock,
                (None, None) => Dock::Stack {
                    id: self.fresh("stack"),
                    panels: vec![panel.clone()],
                },
                (None, Some(dock)) => joined(dock, panel, index.checked_sub(1).map(|i| &panels[i])),
            });
        }
        tree
    }

    /// Puts a panel that left back where `was`, the layout it left, had it:
    /// exactly as it was when nothing else changed since, else in its stack
    /// after the tab it followed, else in a split beside its nearest neighbour
    /// that is still there. `None` when none is.
    fn returned(&mut self, layout: Option<&Dock>, panel: &PanelId, was: &Dock) -> Option<Dock> {
        let present: BTreeSet<_> = layout.into_iter().flat_map(Dock::panels).collect();
        let exact = was
            .panels()
            .filter(|id| *id != panel && !present.contains(id))
            .try_fold(was.clone(), Dock::without);
        if let Some(exact) = exact
            && exact.clone().without(panel).as_ref() == layout
        {
            return Some(exact);
        }
        let layout = layout?;
        let (stack, index) = was.stack_of(panel)?;
        if let Some(Dock::Stack { panels, .. }) = layout.find(stack) {
            let Some(Dock::Stack { panels: before, .. }) = was.find(stack) else {
                return None;
            };
            let index = before[..index]
                .iter()
                .rev()
                .find_map(|before| panels.iter().position(|id| id == before))
                .map_or(0, |before| before + 1);
            let target = PlacementTarget::Tab {
                stack: stack.clone(),
                index,
            };
            return layout.clone().placed(panel, &target);
        }
        let (axis, before, beside) = beside_neighbour(was, stack, layout)?;
        let target = PlacementTarget::Split {
            stack: beside,
            new_stack: stack.clone(),
            split: self.fresh("split"),
            axis,
            ratio: 0.5,
            before,
        };
        layout.clone().placed(panel, &target)
    }

    /// An id no tree of this client has.
    fn fresh(&mut self, kind: &str) -> DockId {
        loop {
            self.ids += 1;
            let id = DockId::new(format!("window-{kind}-{}", self.ids)).expect("dock id");
            let taken = self.docks.values().chain(self.saved.values());
            let left = self.left.iter().map(|left| &left.was);
            if !taken.chain(left).any(|dock| dock.find(&id).is_some()) {
                return id;
            }
        }
    }
}

/// `panel` as a tab right after `before`, which is in the tree by now; without
/// one it leads the first stack.
fn joined(mut dock: Dock, panel: &PanelId, before: Option<&PanelId>) -> Dock {
    let place = before.and_then(|before| dock.stack_of(before));
    let (stack, index) = match place {
        Some((stack, index)) => (stack.clone(), index + 1),
        None => (dock.stacks()[0].0.clone(), 0),
    };
    let target = PlacementTarget::Tab { stack, index };
    dock = dock.placed(panel, &target).expect("a tab beside a panel");
    dock
}

/// The split direction, side and node of `layout` where a stack that `was`
/// had goes: next to the nearest sibling, or what is left of it, of the
/// smallest split around it.
fn beside_neighbour(was: &Dock, stack: &DockId, layout: &Dock) -> Option<(Axis, bool, DockId)> {
    let Dock::Split { axis, children, .. } = was else {
        return None;
    };
    let index = children
        .iter()
        .position(|child| child.find(stack).is_some())?;
    if let Some(found) = beside_neighbour(&children[index], stack, layout) {
        return Some(found);
    }
    let nearest = children[..index]
        .iter()
        .rev()
        .map(|child| (false, child))
        .chain(children[index + 1..].iter().map(|child| (true, child)));
    nearest
        .filter_map(|(before, child)| Some((*axis, before, still_there(child, layout)?)))
        .next()
}

fn still_there(neighbour: &Dock, layout: &Dock) -> Option<DockId> {
    if layout.find(neighbour.id()).is_some() {
        return Some(neighbour.id().clone());
    }
    match neighbour {
        Dock::Split { children, .. } => {
            children.iter().find_map(|child| still_there(child, layout))
        }
        Dock::Stack { .. } => None,
    }
}
