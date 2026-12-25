use super::{DocumentProjection, EditState, LocalEditId, ProjectionError};
use cate_model::{
    Batch, CanvasId, CanvasItemPatch, CanvasRectChange, Document, EpochId, Operation, Panel,
    PanelKind, Relation, RelationId, ResizeAnchors, TerminalCloseReceipt,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const MAX_HISTORY: usize = 64;
/// The largest batch the runtime takes: a closed canvas comes back with the
/// text of its notes.
const MAX_INVERSE_BYTES: usize = 1024 * 1024;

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
        let operations = &batch.operations;
        let inverse = invert(before, after, operations, direction, epoch, sequence)
            .or_else(|| invert_in_order(before, operations, direction, epoch, sequence));
        if let Some(inverse) = inverse {
            self.push(inverse, direction);
        }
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
                discard: BTreeMap::new(),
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

/// The inverse of a batch the other rules do not cover, one operation at a
/// time: each inverse is taken against the document its operation produced,
/// and they run in reverse order (a canvas closed after moving its panels
/// reopens, then the panels move back). `None` when any operation has no
/// rule; empty when any is intentionally irreversible.
fn invert_in_order(
    before: &Document,
    operations: &[Operation],
    direction: Option<LayoutHistoryDirection>,
    epoch: &EpochId,
    sequence: u64,
) -> Option<Vec<Operation>> {
    if operations.len() < 2 {
        return None;
    }
    let mut document = before.clone();
    let mut pieces = Vec::with_capacity(operations.len());
    for operation in operations {
        let single = std::slice::from_ref(operation);
        let mut next = document.clone();
        next.apply_batch(
            &Batch {
                operations: single.to_vec(),
                discard: BTreeMap::new(),
            },
            |_| Ok(()),
        )
        .ok()?;
        let inverse = invert(&document, &next, single, direction, epoch, sequence)?;
        if inverse.is_empty() {
            return Some(Vec::new());
        }
        pieces.push(inverse);
        document = next;
    }
    Some(pieces.into_iter().rev().flatten().collect())
}

/// The conditional inverse of one batch, or `None` when it has no rule.
/// Empty when the batch is intentionally irreversible.
fn invert(
    before: &Document,
    after: &Document,
    operations: &[Operation],
    direction: Option<LayoutHistoryDirection>,
    epoch: &EpochId,
    sequence: u64,
) -> Option<Vec<Operation>> {
    if let [
        Operation::CompareSharedBorderResize {
            canvas,
            node,
            side,
            changes,
            ..
        },
    ] = operations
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
        return Some(inverse.into_iter().collect());
    }
    if let [
        Operation::CompareCanvasArrangement {
            canvas,
            entire_canvas,
            changes,
        },
    ] = operations
    {
        let inverse = invert_canvas_rects(before, after, canvas, changes).map(|changes| {
            Operation::CompareCanvasArrangement {
                canvas: canvas.clone(),
                entire_canvas: *entire_canvas,
                changes,
            }
        });
        return Some(inverse.into_iter().collect());
    }
    let occurred = || TerminalCloseReceipt {
        epoch: epoch.clone(),
        sequence,
    };
    let terminal = match operations {
        [Operation::CloseRecoverableTerminal { .. } | Operation::CloseRecoverableWindow { .. }]
            if direction.is_none() =>
        {
            Some((true, occurred()))
        }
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
        let mut inverse: Vec<_> = records
            .into_iter()
            .map(|closure| Operation::CompareTerminalClosure {
                closure: Box::new(closure),
                receipt: receipt.clone(),
                reopen,
            })
            .collect();
        if inverse.is_empty()
            && let [Operation::CloseRecoverableWindow { .. }] = operations
            && let Some(closure) = before.stateless_closure(after)
        {
            inverse.push(Operation::CompareStatelessClosure {
                closure: Box::new(closure),
                reopen: true,
            });
        }
        return Some(inverse);
    }
    if let Some(operations) = invert_records(before, after, operations, direction) {
        return Some(operations);
    }
    let closure = match operations {
        [Operation::CompareStatelessClosure { reopen, .. }] if direction.is_some() => Some(!reopen),
        // Undoing a stateless creation closes it conditionally. Other panels
        // that own a resource have no creation inverse: undo never stops
        // resource execution.
        operations
            if direction.is_none()
                && operations.iter().all(|operation| {
                    matches!(operation, Operation::CreatePanel { panel, .. }
                        if matches!(panel.kind, PanelKind::Surface | PanelKind::Canvas))
                }) =>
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
        return Some(
            records
                .into_iter()
                .map(|closure| Operation::CompareStatelessClosure {
                    closure: Box::new(closure),
                    reopen,
                })
                .collect(),
        );
    }
    let mut panels = BTreeSet::new();
    let mut splits = BTreeSet::new();
    let mut nodes = BTreeMap::<_, Option<ResizeAnchors>>::new();
    let mut titles = BTreeSet::new();
    let mut relations = BTreeSet::new();
    let mut items = BTreeSet::new();
    for operation in operations {
        match operation {
            Operation::AddItem { canvas, item } if direction.is_none() => {
                items.insert((canvas, item.id()));
            }
            Operation::UpdateItem { canvas, patch } if direction.is_none() => {
                items.insert((canvas, patch.id()));
            }
            Operation::RemoveItem { canvas, item } if direction.is_none() => {
                items.insert((canvas, item.clone()));
            }
            Operation::CompareItem {
                canvas,
                expected,
                replacement,
                ..
            } if direction.is_some() => {
                let named = expected.iter().chain(replacement);
                items.extend(named.map(|item| (canvas, item.id())));
            }
            Operation::CompareItemFields {
                canvas,
                replacement,
                ..
            } if direction.is_some() => {
                items.insert((canvas, replacement.id()));
            }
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
            _ => return None,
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
                        discard: BTreeMap::new(),
                    },
                    |_| Ok(()),
                )
                .is_err()
            {
                return Some(Vec::new());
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
                anchors.right &= replacement.x != expected.x && replacement.width != expected.width;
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
    // Items before the relations that end at them.
    operations.extend(items.into_iter().filter_map(|(canvas, id)| {
        let item = |document: &Document| document.canvases.get(canvas)?.item(&id);
        let canvas = canvas.clone();
        match (item(after), item(before)) {
            (Some(current), Some(previous)) => Some(Operation::CompareItemFields {
                canvas,
                expected: Box::new(CanvasItemPatch::between(&previous, &current)?),
                replacement: Box::new(CanvasItemPatch::between(&current, &previous)?),
            }),
            (None, None) => None,
            (expected, replacement) => Some(Operation::CompareItem {
                canvas,
                relations: match replacement {
                    Some(_) => removed_relations(before, after),
                    None => BTreeMap::new(),
                },
                expected: expected.map(Box::new),
                replacement: replacement.map(Box::new),
            }),
        }
    }));
    operations.extend(
        relations
            .into_iter()
            .filter_map(|id| relation_inverse(before, after, id)),
    );

    let inverse = Batch {
        operations,
        discard: BTreeMap::new(),
    };
    if !panels.is_empty() && !inverse.operations.is_empty() {
        let mut restored = after.clone();
        if restored.apply_batch(&inverse, |_| Ok(())).is_err() || restored != *before {
            return Some(Vec::new());
        }
    }
    Some(inverse.operations)
}

fn removed_relations(before: &Document, after: &Document) -> BTreeMap<RelationId, Relation> {
    let mut removed = before.relations.clone();
    removed.retain(|id, _| !after.relations.contains_key(id));
    removed
}

fn relation_inverse(before: &Document, after: &Document, id: &RelationId) -> Option<Operation> {
    let replacement = before.relations.get(id);
    let expected = after.relations.get(id);
    (replacement != expected).then(|| Operation::CompareRelation {
        id: id.clone(),
        expected: expected.cloned().map(Box::new),
        replacement: replacement.cloned().map(Box::new),
    })
}

/// Inverses for panel record replacements, panel worktree bindings and
/// worktree metadata edits, as conditional operations. `None` when the batch
/// holds other operations; an empty inverse when a record owns a session or
/// a worktree's lifecycle moved, because undo never stops a session or
/// rewrites a checkout.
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
            Operation::ReplacePanel { id, .. } | Operation::SetPanelWorktree { id, .. }
                if direction.is_none() =>
            {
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
            // The lines a panel lost or that turned round as it became
            // another kind.
            Operation::CompareRelation { .. } if direction.is_some() => {}
            _ => return None,
        }
    }
    if panels.is_empty() && worktrees.is_empty() {
        return None;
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
    let relations: BTreeSet<_> = before
        .relations
        .keys()
        .chain(after.relations.keys())
        .collect();
    let relations = relations.into_iter();
    inverse.extend(relations.filter_map(|id| relation_inverse(before, after, id)));
    Some(inverse)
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
        let batch = rebase_panel_records(&self.confirmed.document, batch);
        let id = self.submit(batch)?;
        self.journal
            .back_mut()
            .expect("submitted layout inverse")
            .layout_direction = Some(direction);
        Ok(id)
    }
}

/// Restores only the panel record fields a peer left alone (legacy
/// field-level undo). A recorded `ComparePanelRecord` expects the whole
/// record this client wrote; when a peer has since changed some of its
/// fields, it is rebased on the current record so the peer's fields stay and
/// the rest still revert. A replacement by another kind of panel stays whole:
/// its guard skips it once a peer edits the new panel. A batch left with
/// nothing to restore is sent as recorded, where its guards skip it.
fn rebase_panel_records(document: &Document, batch: Batch) -> Batch {
    let mut rebased = Vec::with_capacity(batch.operations.len());
    for operation in &batch.operations {
        match operation {
            Operation::ComparePanelRecord {
                id,
                expected,
                replacement,
            } if document.panels.get(id).is_some_and(|current| {
                current != &**expected
                    && current.kind == expected.kind
                    && current.kind == replacement.kind
            }) =>
            {
                let current = &document.panels[id];
                let merged = merge_panel(expected, replacement, current);
                if merged != *current {
                    rebased.push(Operation::ComparePanelRecord {
                        id: id.clone(),
                        expected: Box::new(current.clone()),
                        replacement: Box::new(merged),
                    });
                }
            }
            operation => rebased.push(operation.clone()),
        }
    }
    if rebased.is_empty() {
        return batch;
    }
    Batch {
        operations: rebased,
        discard: batch.discard,
    }
}

/// A three-way merge of one panel record of an unchanged kind: each field
/// takes `replacement` where `current` still equals `base`, and keeps
/// `current` otherwise.
fn merge_panel(base: &Panel, replacement: &Panel, current: &Panel) -> Panel {
    fn pick<T: Clone + PartialEq>(base: &T, replacement: &T, current: &T) -> T {
        if current == base {
            replacement.clone()
        } else {
            current.clone()
        }
    }
    let mut fields = current.fields.clone();
    let keys: BTreeSet<_> = base
        .fields
        .keys()
        .chain(replacement.fields.keys())
        .cloned()
        .collect();
    for key in keys {
        if current.fields.get(&key) != base.fields.get(&key) {
            continue;
        }
        match replacement.fields.get(&key) {
            Some(value) => fields.insert(key, value.clone()),
            None => fields.remove(&key),
        };
    }
    Panel {
        kind: current.kind,
        title: pick(&base.title, &replacement.title, &current.title),
        canvas: pick(&base.canvas, &replacement.canvas, &current.canvas),
        worktree: pick(&base.worktree, &replacement.worktree, &current.worktree),
        fields,
    }
}
