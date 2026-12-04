use super::{DocumentProjection, EditState, LocalEditId, ProjectionError};
use cate_model::{
    Batch, CanvasId, CanvasRectChange, Document, EpochId, Operation, ResizeAnchors,
    TerminalCloseReceipt,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const MAX_HISTORY: usize = 64;
const MAX_INVERSE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutHistoryDirection {
    Undo,
    Redo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutHistoryState {
    pub can_undo: bool,
    pub can_redo: bool,
}

#[derive(Clone, Default)]
pub(super) struct LayoutHistory {
    undo: VecDeque<Batch>,
    redo: VecDeque<Batch>,
    expired: Option<LocalEditId>,
}

impl LayoutHistory {
    pub(super) fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.expired = None;
    }

    pub(super) fn expire(
        &mut self,
        direction: Option<LayoutHistoryDirection>,
        batch: &Batch,
        edit: LocalEditId,
    ) {
        if let Some(direction) = direction {
            let source = match direction {
                LayoutHistoryDirection::Undo => &mut self.undo,
                LayoutHistoryDirection::Redo => &mut self.redo,
            };
            if source.back() == Some(batch) {
                source.pop_back();
            }
        }
        self.expired = Some(edit);
    }

    pub(super) fn record(
        &mut self,
        before: &Document,
        after: &Document,
        batch: &Batch,
        direction: Option<LayoutHistoryDirection>,
        epoch: &EpochId,
        sequence: u64,
    ) {
        if let [
            Operation::CompareSharedBorderResize {
                canvas,
                node,
                side,
                changes,
                ..
            },
        ] = batch.operations.as_slice()
        {
            let inverse = invert_canvas_rects(before, after, canvas, changes).map(|changes| {
                Operation::CompareSharedBorderResize {
                    canvas: canvas.clone(),
                    node: node.clone(),
                    side: *side,
                    neighbors: after.canvases[canvas]
                        .shared_border_neighbors(node, *side)
                        .map(|(id, _)| id.clone())
                        .collect(),
                    changes,
                }
            });
            self.push(inverse.into_iter().collect(), direction);
            return;
        }
        if let [
            Operation::CompareCanvasArrangement {
                canvas,
                entire_canvas,
                changes,
            },
        ] = batch.operations.as_slice()
        {
            let inverse = invert_canvas_rects(before, after, canvas, changes).map(|changes| {
                Operation::CompareCanvasArrangement {
                    canvas: canvas.clone(),
                    entire_canvas: *entire_canvas,
                    changes,
                }
            });
            self.push(inverse.into_iter().collect(), direction);
            return;
        }
        if let Some(operations) = invert_canvas_close(before, after, &batch.operations, direction) {
            self.push(operations, direction);
            return;
        }
        let occurred = || TerminalCloseReceipt {
            epoch: epoch.clone(),
            sequence,
        };
        let terminal = match batch.operations.as_slice() {
            [
                Operation::CloseRecoverableTerminal { .. }
                | Operation::CloseRecoverableWindow { .. },
            ] if direction.is_none() => Some((true, occurred())),
            [
                Operation::CompareTerminalClosure {
                    receipt, reopen, ..
                },
            ] if direction.is_some() => Some(if *reopen {
                (false, receipt.clone())
            } else {
                (true, occurred())
            }),
            _ => None,
        };
        if let Some((reopen, receipt)) = terminal {
            let records = if reopen {
                before.terminal_closure(after)
            } else {
                after.terminal_closure(before)
            };
            let mut operations: Vec<_> = records
                .into_iter()
                .map(|closure| Operation::CompareTerminalClosure {
                    closure: Box::new(closure),
                    receipt: receipt.clone(),
                    reopen,
                })
                .collect();
            if operations.is_empty()
                && let [Operation::CloseRecoverableWindow { .. }] = batch.operations.as_slice()
                && let Some(closure) = before.stateless_closure(after)
            {
                operations.push(Operation::CompareStatelessClosure {
                    closure: Box::new(closure),
                    reopen: true,
                });
            }
            self.push(operations, direction);
            return;
        }
        if let Some(operations) = invert_records(before, after, &batch.operations, direction) {
            self.push(operations, direction);
            return;
        }
        let closure = match batch.operations.as_slice() {
            [Operation::CompareStatelessClosure { reopen, .. }] if direction.is_some() => {
                Some(!reopen)
            }
            // Undoing a stateless creation closes it conditionally. Panels
            // that own a resource have no creation inverse: undo never stops
            // resource execution.
            operations
                if direction.is_none()
                    && operations
                        .iter()
                        .all(|operation| matches!(operation, Operation::CreatePanel { .. })) =>
            {
                Some(false)
            }
            operations
                if direction.is_none()
                    && operations.iter().all(|operation| {
                        matches!(
                            operation,
                            Operation::RemovePanel { .. } | Operation::CloseWindow { .. }
                        )
                    }) =>
            {
                Some(true)
            }
            _ => None,
        };
        if let Some(reopen) = closure {
            let records = if reopen {
                before.stateless_closure(after)
            } else {
                after.stateless_closure(before)
            };
            self.push(
                records
                    .into_iter()
                    .map(|closure| Operation::CompareStatelessClosure {
                        closure: Box::new(closure),
                        reopen,
                    })
                    .collect(),
                direction,
            );
            return;
        }
        let mut panels = BTreeSet::new();
        let mut splits = BTreeSet::new();
        let mut nodes = BTreeMap::<_, Option<ResizeAnchors>>::new();
        let mut titles = BTreeSet::new();
        let mut relations = BTreeSet::new();
        for operation in &batch.operations {
            match operation {
                Operation::MovePanel { id, .. } if direction.is_none() => {
                    panels.insert(id.clone());
                }
                Operation::ComparePanelPlacement { id, .. } if direction.is_some() => {
                    panels.insert(id.clone());
                }
                Operation::ComparePanelPlacements { panels: moved, .. } if direction.is_some() => {
                    panels.extend(moved.iter().cloned());
                }
                Operation::SetSplitRatios { split, .. } if direction.is_none() => {
                    splits.insert(split);
                }
                Operation::CompareSplitRatios { split, .. } if direction.is_some() => {
                    splits.insert(split);
                }
                Operation::SetNodeRect { canvas, node, .. } if direction.is_none() => {
                    nodes.entry((canvas, node)).or_default();
                }
                Operation::CompareNodeRect { canvas, node, .. } => {
                    nodes.entry((canvas, node)).or_default();
                }
                Operation::CompareNodeResize {
                    canvas,
                    node,
                    anchors,
                    ..
                } => {
                    let inverse = nodes
                        .entry((canvas, node))
                        .or_default()
                        .get_or_insert_default();
                    inverse.right |= anchors.right;
                    inverse.bottom |= anchors.bottom;
                }
                Operation::SetTitle { id, .. } if direction.is_none() => {
                    titles.insert(id);
                }
                Operation::CompareTitle { id, .. } if direction.is_some() => {
                    titles.insert(id);
                }
                Operation::AddRelation { id, .. } | Operation::RemoveRelation { id }
                    if direction.is_none() =>
                {
                    relations.insert(id);
                }
                Operation::CompareRelation { id, expected, .. } => {
                    relations.insert(id);
                    // Choosing a connected pair again edits the existing one.
                    if expected.is_none() {
                        relations.extend(
                            after
                                .relations
                                .keys()
                                .filter(|id| before.relations.get(*id) != after.relations.get(*id)),
                        );
                    }
                }
                _ => return,
            }
        }

        let mut operations: Vec<_> = splits
            .into_iter()
            .filter_map(|split| {
                let previous = before.split_layout(split)?;
                let expected = after.split_layout(split)?;
                (previous.axis == expected.axis
                    && previous.children == expected.children
                    && previous.ratios != expected.ratios)
                    .then(|| Operation::CompareSplitRatios {
                        split: split.clone(),
                        expected,
                        replacement: previous.ratios,
                    })
            })
            .collect();

        if !panels.is_empty() {
            // A surviving node can acquire new geometry when a move recreates
            // it under the same ID. Restore its fields separately from its dock.
            for (canvas, current) in &after.canvases {
                if let Some(previous) = before.canvases.get(canvas) {
                    for (node, current) in &current.nodes {
                        if previous
                            .nodes
                            .get(node)
                            .is_some_and(|previous| previous.rect != current.rect)
                        {
                            nodes.entry((canvas, node)).or_default();
                        }
                    }
                }
            }

            // The placement guard observes the roots after any independent
            // resize inverses have run. Peer resizing can therefore still
            // block restoration of the affected root.
            let mut resized;
            let placement_source = if operations.is_empty() {
                after
            } else {
                resized = after.clone();
                if resized
                    .apply_batch(
                        &Batch {
                            operations: operations.clone(),
                            discard: BTreeSet::new(),
                        },
                        |_| Ok(()),
                    )
                    .is_err()
                {
                    self.push(Vec::new(), direction);
                    return;
                }
                &resized
            };
            operations.extend(placement_source.panel_placements_inverse(before, &panels));
        }

        operations.extend(nodes.into_iter().filter_map(|((canvas, node), anchors)| {
            let replacement = before.canvases.get(canvas)?.nodes.get(node)?.rect;
            let current = after.canvases.get(canvas)?.nodes.get(node)?;
            let expected = current.rect;
            (replacement != expected).then(|| {
                let canvas = canvas.clone();
                let node = node.clone();
                if let Some(mut anchors) = anchors {
                    anchors.right &=
                        replacement.x != expected.x && replacement.width != expected.width;
                    anchors.bottom &=
                        replacement.y != expected.y && replacement.height != expected.height;
                    Operation::CompareNodeResize {
                        canvas,
                        node,
                        expected,
                        replacement,
                        anchors,
                        minimum: cate_model::node_minimum(&after.panels, &current.dock),
                    }
                } else {
                    Operation::CompareNodeRect {
                        canvas,
                        node,
                        expected,
                        replacement,
                    }
                }
            })
        }));
        operations.extend(titles.into_iter().filter_map(|id| {
            let replacement = &before.panels.get(id)?.title;
            let expected = &after.panels.get(id)?.title;
            (replacement != expected).then(|| Operation::CompareTitle {
                id: id.clone(),
                expected: expected.clone(),
                replacement: replacement.clone(),
            })
        }));
        operations.extend(relations.into_iter().filter_map(|id| {
            let replacement = before.relations.get(id);
            let expected = after.relations.get(id);
            (replacement != expected).then(|| Operation::CompareRelation {
                id: id.clone(),
                expected: expected.cloned().map(Box::new),
                replacement: replacement.cloned().map(Box::new),
            })
        }));

        let inverse = Batch {
            operations,
            discard: BTreeSet::new(),
        };
        if !panels.is_empty() && !inverse.operations.is_empty() {
            let mut restored = after.clone();
            if restored.apply_batch(&inverse, |_| Ok(())).is_err() || restored != *before {
                self.push(Vec::new(), direction);
                return;
            }
        }
        self.push(inverse.operations, direction);
    }

    fn push(&mut self, operations: Vec<Operation>, direction: Option<LayoutHistoryDirection>) {
        let destination = match direction {
            Some(LayoutHistoryDirection::Undo) => {
                self.undo.pop_back();
                &mut self.redo
            }
            Some(LayoutHistoryDirection::Redo) => {
                self.redo.pop_back();
                &mut self.undo
            }
            None if !operations.is_empty() => {
                self.redo.clear();
                &mut self.undo
            }
            None => return,
        };
        if !operations.is_empty() {
            let batch = Batch {
                operations,
                discard: BTreeSet::new(),
            };
            if serde_json::to_writer(
                super::Counter {
                    remaining: MAX_INVERSE_BYTES,
                },
                &batch,
            )
            .is_err()
            {
                return;
            }
            if destination.len() == MAX_HISTORY {
                destination.pop_front();
            }
            destination.push_back(batch);
        }
    }
}

/// Inverses for panel record replacements and worktree metadata edits, as
/// conditional operations. `None` when the batch holds other operations; an
/// empty inverse when a record owns a session or a worktree's lifecycle
/// moved, because undo never stops a session or rewrites a checkout.
fn invert_records(
    before: &Document,
    after: &Document,
    operations: &[Operation],
    direction: Option<LayoutHistoryDirection>,
) -> Option<Vec<Operation>> {
    let mut panels = BTreeSet::new();
    let mut worktrees = BTreeSet::new();
    for operation in operations {
        match operation {
            Operation::ReplacePanel { id, .. } if direction.is_none() => {
                panels.insert(id);
            }
            Operation::ComparePanelRecord { id, .. } if direction.is_some() => {
                panels.insert(id);
            }
            Operation::SetWorktree { id, .. } if direction.is_none() => {
                worktrees.insert(id);
            }
            Operation::CompareWorktree { id, .. } if direction.is_some() => {
                worktrees.insert(id);
            }
            _ => return None,
        }
    }
    let mut inverse = Vec::new();
    for id in panels {
        let (Some(previous), Some(current)) = (before.panels.get(id), after.panels.get(id)) else {
            return Some(Vec::new());
        };
        if !previous.replaceable_without_session() || !current.replaceable_without_session() {
            return Some(Vec::new());
        }
        if previous != current {
            inverse.push(Operation::ComparePanelRecord {
                id: id.clone(),
                expected: Box::new(current.clone()),
                replacement: Box::new(previous.clone()),
            });
        }
    }
    for id in worktrees {
        let (Some(previous), Some(current)) = (before.worktrees.get(id), after.worktrees.get(id))
        else {
            return Some(Vec::new());
        };
        if !previous.same_lifecycle(current) {
            return Some(Vec::new());
        }
        if previous != current {
            inverse.push(Operation::CompareWorktree {
                id: id.clone(),
                expected: Box::new(current.clone()),
                replacement: Box::new(previous.clone()),
            });
        }
    }
    Some(inverse)
}

/// Closing a canvas after moving its panels to another canvas is one step:
/// the moves, then the stateless closure of the emptied canvas. Undo reopens
/// the canvas and then puts the panels back; redo moves them out and closes
/// it again. `None` for any other batch.
fn invert_canvas_close(
    before: &Document,
    after: &Document,
    operations: &[Operation],
    direction: Option<LayoutHistoryDirection>,
) -> Option<Vec<Operation>> {
    let moved = |operations: &[Operation]| {
        let mut panels = BTreeSet::new();
        for operation in operations {
            match operation {
                Operation::MovePanel { id, .. } if direction.is_none() => {
                    panels.insert(id.clone());
                }
                Operation::ComparePanelPlacement { id, .. } if direction.is_some() => {
                    panels.insert(id.clone());
                }
                Operation::ComparePanelPlacements { panels: moved, .. } if direction.is_some() => {
                    panels.extend(moved.iter().cloned());
                }
                _ => return None,
            }
        }
        (!panels.is_empty()).then_some(panels)
    };
    let apply = |document: &Document, operations: &[Operation]| {
        let mut applied = document.clone();
        applied
            .apply_batch(
                &Batch {
                    operations: operations.to_vec(),
                    discard: BTreeSet::new(),
                },
                |_| Ok(()),
            )
            .ok()
            .map(|_| applied)
    };
    let closes = |operation: &Operation| match operation {
        Operation::RemovePanel { id } => {
            direction.is_none()
                && before
                    .panels
                    .get(id)
                    .is_some_and(|panel| panel.kind == cate_model::PanelKind::Canvas)
        }
        Operation::CompareStatelessClosure { reopen, .. } => direction.is_some() && !reopen,
        _ => false,
    };
    if let [moves @ .., close] = operations
        && closes(close)
    {
        // Moved out, then closed: reopen, then move back.
        let panels = moved(moves)?;
        let middle = apply(before, moves)?;
        let closure = middle.stateless_closure(after)?;
        return Some(vec![
            Operation::CompareStatelessClosure {
                closure: Box::new(closure),
                reopen: true,
            },
            middle.panel_placements_inverse(before, &panels)?,
        ]);
    }
    if let [
        reopen @ Operation::CompareStatelessClosure { reopen: true, .. },
        moves @ ..,
    ] = operations
        && direction.is_some()
    {
        // Reopened, then moved back: move out again, then close.
        let panels = moved(moves)?;
        let middle = apply(before, std::slice::from_ref(reopen))?;
        let closure = middle.stateless_closure(before)?;
        return Some(vec![
            after.panel_placements_inverse(&middle, &panels)?,
            Operation::CompareStatelessClosure {
                closure: Box::new(closure),
                reopen: false,
            },
        ]);
    }
    None
}

fn invert_canvas_rects(
    before: &Document,
    after: &Document,
    canvas: &CanvasId,
    changes: &[CanvasRectChange],
) -> Option<Vec<CanvasRectChange>> {
    let previous = before.canvases.get(canvas)?;
    let current = after.canvases.get(canvas)?;
    let inverse = changes
        .iter()
        .map(|change| {
            let replacement = previous.nodes.get(&change.node)?.rect;
            let now = current.nodes.get(&change.node)?;
            Some(CanvasRectChange {
                node: change.node.clone(),
                expected: now.rect,
                replacement,
                minimum: cate_model::node_minimum(&after.panels, &now.dock),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    inverse
        .iter()
        .any(|change| change.expected != change.replacement)
        .then_some(inverse)
}

impl DocumentProjection {
    pub fn layout_history(&self) -> LayoutHistoryState {
        LayoutHistoryState {
            can_undo: !self.layout.undo.is_empty(),
            can_redo: !self.layout.redo.is_empty(),
        }
    }

    pub fn available_layout_history(&self) -> LayoutHistoryState {
        if self.layout_history_pending() {
            LayoutHistoryState {
                can_undo: false,
                can_redo: false,
            }
        } else {
            self.layout_history()
        }
    }

    pub(crate) fn take_expired_layout_edit(&mut self) -> Option<LocalEditId> {
        self.layout.expired.take()
    }

    fn layout_history_pending(&self) -> bool {
        self.journal.iter().any(|entry| {
            !matches!(entry.status.state, EditState::Accepted { sequence, .. } if sequence <= self.confirmed.sequence)
        })
    }

    pub fn submit_layout_history(
        &mut self,
        direction: LayoutHistoryDirection,
    ) -> Result<LocalEditId, ProjectionError> {
        if self.layout_history_pending() {
            return Err(ProjectionError::HistoryPending);
        }
        let batch = match direction {
            LayoutHistoryDirection::Undo => self.layout.undo.back(),
            LayoutHistoryDirection::Redo => self.layout.redo.back(),
        }
        .cloned()
        .ok_or(ProjectionError::NoHistory)?;
        let id = self.submit(batch)?;
        self.journal
            .back_mut()
            .expect("submitted layout inverse")
            .layout_direction = Some(direction);
        Ok(id)
    }
}
