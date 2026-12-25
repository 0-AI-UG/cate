use super::{
    dock::{normalized, validate_split_ratio, without_panels_tracking_split},
    validation::valid_split_weights,
    *,
};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PlacementTarget {
    /// A tab in a stack of a canvas node.
    Tab { stack: DockId, index: usize },
    /// A window's list of panels; a window that is not there opens. How the
    /// window is split is each client's own and never part of an operation.
    Window {
        window: WindowId,
        #[serde(default)]
        place: WindowPlace,
    },
    CanvasNode {
        canvas: CanvasId,
        node: NodeId,
        stack: DockId,
        rect: Rect,
    },
    Split {
        /// Existing dock node: either a stack or an entire split group.
        stack: DockId,
        new_stack: DockId,
        split: DockId,
        axis: Axis,
        /// Fraction of target space assigned to the first side.
        ratio: f64,
        before: bool,
    },
}

impl PlacementTarget {
    /// The end of `window`'s list.
    pub fn window(window: WindowId) -> Self {
        Self::Window {
            window,
            place: WindowPlace::Last,
        }
    }

    /// Right after `panel` in `window`'s list.
    pub fn after(window: WindowId, panel: PanelId) -> Self {
        Self::Window {
            window,
            place: WindowPlace::After(panel),
        }
    }
}

/// Where a panel joins a window's list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WindowPlace {
    #[default]
    Last,
    First,
    /// Right after this panel, or last when the window does not have it.
    After(PanelId),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitLayout {
    pub axis: Axis,
    pub children: Vec<DockId>,
    pub ratios: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Operation {
    CreatePanel {
        id: PanelId,
        panel: Panel,
        target: PlacementTarget,
    },
    ReplacePanel {
        id: PanelId,
        panel: Panel,
    },
    EditBrowser {
        id: PanelId,
        operation: crate::BrowserTabOperation,
    },
    MovePanel {
        id: PanelId,
        target: PlacementTarget,
    },
    ComparePanelPlacement {
        id: PanelId,
        roots: Vec<PlacementRootChange>,
    },
    ComparePanelPlacements {
        panels: BTreeSet<PanelId>,
        roots: Vec<PlacementRootChange>,
    },
    SetSplitRatios {
        split: DockId,
        ratios: Vec<f64>,
    },
    CompareSplitRatios {
        split: DockId,
        expected: SplitLayout,
        replacement: Vec<f64>,
    },
    CloseWindow {
        window: WindowId,
    },
    RemovePanel {
        id: PanelId,
    },
    CloseRecoverableTerminal {
        id: PanelId,
    },
    CloseRecoverableWindow {
        window: WindowId,
    },
    CompareTerminalClosure {
        closure: Box<PanelClosure>,
        receipt: TerminalCloseReceipt,
        reopen: bool,
    },
    /// Puts back the records one removal took, of any kind, or removes them
    /// again. It carries no session state: a restored terminal starts anew.
    CompareStatelessClosure {
        closure: Box<PanelClosure>,
        reopen: bool,
    },
    SetTitle {
        id: PanelId,
        title: String,
    },
    SetAutomaticTerminalTitle {
        id: PanelId,
        title: String,
    },
    CompareTitle {
        id: PanelId,
        expected: String,
        replacement: String,
    },
    SetPanelWorktree {
        id: PanelId,
        worktree: Option<WorktreeId>,
    },
    /// Set how a panel that takes prompts receives its relation context.
    /// It changes the record's field only, so the panel's session stays.
    SetRelationContextMode {
        id: PanelId,
        mode: crate::relations::RelationContextMode,
    },
    /// Pick the terminal whose edits a Review panel shows in `worktree`, or
    /// all of them.
    SetReviewSource {
        id: PanelId,
        worktree: Option<WorktreeId>,
        source: Option<PanelId>,
    },
    SetNodeRect {
        canvas: CanvasId,
        node: NodeId,
        rect: Rect,
    },
    CompareNodeRect {
        canvas: CanvasId,
        node: NodeId,
        expected: Rect,
        replacement: Rect,
    },
    CompareNodeResize {
        canvas: CanvasId,
        node: NodeId,
        expected: Rect,
        replacement: Rect,
        anchors: ResizeAnchors,
        minimum: crate::PanelSize,
    },
    CompareSharedBorderResize {
        canvas: CanvasId,
        node: NodeId,
        side: Side,
        neighbors: Vec<NodeId>,
        changes: Vec<CanvasRectChange>,
    },
    CompareCanvasArrangement {
        canvas: CanvasId,
        entire_canvas: bool,
        changes: Vec<CanvasRectChange>,
    },
    AddRelation {
        id: RelationId,
        relation: Relation,
    },
    RemoveRelation {
        id: RelationId,
    },
    CompareRelation {
        id: RelationId,
        expected: Option<Box<Relation>>,
        replacement: Option<Box<Relation>>,
    },
    /// Areas, notes and skills of a canvas. Removing one removes its
    /// relations.
    AddItem {
        canvas: CanvasId,
        item: CanvasItem,
    },
    UpdateItem {
        canvas: CanvasId,
        patch: CanvasItemPatch,
    },
    RemoveItem {
        canvas: CanvasId,
        item: CanvasItemId,
    },
    /// Removes an item that still equals `expected`, or puts back
    /// `replacement` with the relations that went with it.
    CompareItem {
        canvas: CanvasId,
        expected: Option<Box<CanvasItem>>,
        replacement: Option<Box<CanvasItem>>,
        relations: BTreeMap<RelationId, Relation>,
    },
    /// Writes each field that still is as `expected` says.
    CompareItemFields {
        canvas: CanvasId,
        expected: Box<CanvasItemPatch>,
        replacement: Box<CanvasItemPatch>,
    },
    SetWorktree {
        id: WorktreeId,
        worktree: Worktree,
    },
    RemoveWorktree {
        id: WorktreeId,
    },
    /// Replace a panel record that still equals `expected`, as
    /// `ReplacePanel` would. Neither side may be a Terminal or Editor, so a
    /// conditional replacement never stops or starts a session.
    ComparePanelRecord {
        id: PanelId,
        expected: Box<Panel>,
        replacement: Box<Panel>,
    },
    /// Restore a worktree's color and label while its record still equals
    /// `expected`. Path, status and pull request belong to the runtime's
    /// worktree lifecycle and must match on both sides.
    CompareWorktree {
        id: WorktreeId,
        expected: Box<Worktree>,
        replacement: Box<Worktree>,
    },
}

impl Panel {
    /// Kinds whose record can be swapped without a session: everything but
    /// Terminal and Editor.
    pub fn replaceable_without_session(&self) -> bool {
        !matches!(self.kind, PanelKind::Terminal | PanelKind::Editor)
    }
}

impl Worktree {
    /// Whether `other` differs from this record only in color or label.
    pub fn same_lifecycle(&self, other: &Self) -> bool {
        self.path == other.path && self.status == other.status && self.pr_number == other.pr_number
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub operations: Vec<Operation>,
    /// The work this batch may end, by panel; the owning guard decides whether
    /// it is required and whether it still covers what the panel holds.
    #[serde(with = "discards")]
    pub discard: BTreeMap<PanelId, Discard>,
}

/// Written as pairs, so a batch that discards nothing reads and hashes as it
/// did when this was a list of panels: receipts and saved edits stay valid.
pub mod discards {
    use super::*;
    use serde::{Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(
        discard: &BTreeMap<PanelId, Discard>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(discard)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<PanelId, Discard>, D::Error> {
        let pairs = Vec::<(PanelId, Discard)>::deserialize(deserializer)?;
        let listed = pairs.len();
        let discard = BTreeMap::from_iter(pairs);
        if discard.len() != listed {
            return Err(D::Error::custom("a panel is listed twice in discard"));
        }
        Ok(discard)
    }
}

/// What may be lost with one removed or replaced panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Discard {
    /// Whatever the panel holds when it goes, without having asked.
    Anything,
    /// Only the work the runtime reported under this stamp: a person's answer
    /// never covers a program started or text written after the question.
    Work(String),
}

impl Discard {
    pub fn covers(&self, work: &str) -> bool {
        match self {
            Self::Anything => true,
            Self::Work(stamp) => stamp == work,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Change<'a> {
    pub before: &'a Document,
    pub after: &'a Document,
    pub removed: &'a BTreeSet<PanelId>,
    /// Existing IDs whose session is replaced, while keeping placement/edges.
    pub replaced: &'a BTreeSet<PanelId>,
    pub discard: &'a BTreeMap<PanelId, Discard>,
}

fn invalid(reason: &'static str) -> DocumentError {
    DocumentError::InvalidOperation(reason)
}
fn gone(reason: &'static str) -> DocumentError {
    DocumentError::Gone(reason)
}

impl Document {
    /// Prepare and validate the entire batch before calling higher-layer guards
    /// once. Neither rejection nor guard failure changes the authoritative value.
    /// No resources start/stop here. IDs and tab indexes come from the caller.
    pub fn apply_batch(
        &mut self,
        batch: &Batch,
        guard: impl FnOnce(Change<'_>) -> Result<(), DocumentError>,
    ) -> Result<BTreeSet<PanelId>, DocumentError> {
        self.validate()?;
        if batch.operations.is_empty() || batch.operations.len() > 256 {
            return Err(invalid("batch must contain between 1 and 256 operations"));
        }
        if batch.operations.iter().any(|operation| {
            matches!(
                operation,
                Operation::CloseRecoverableTerminal { .. }
                    | Operation::CloseRecoverableWindow { .. }
                    | Operation::CompareTerminalClosure { .. }
            )
        }) && (batch.operations.len() != 1 || !batch.discard.is_empty())
        {
            return Err(invalid(
                "recoverable terminal close must be a standalone operation",
            ));
        }
        let mut next = self.clone();
        let mut replaced = BTreeSet::new();
        for operation in &batch.operations {
            if let Operation::CreatePanel { id, .. } = operation
                && self.panels.contains_key(id)
            {
                return Err(invalid(
                    "existing panel IDs cannot be removed and recreated in one batch",
                ));
            }
            if let Operation::ReplacePanel { id, .. } = operation {
                if !self.panels.contains_key(id) {
                    return Err(gone("replacement must name an existing panel"));
                }
                replaced.insert(id.clone());
            }
            if let Operation::ComparePanelRecord { id, expected, .. } = operation
                && next.panels.get(id) == Some(expected)
            {
                replaced.insert(id.clone());
            }
            next.apply(operation)?;
        }
        next.validate()?;
        let removed: BTreeSet<_> = self
            .panels
            .keys()
            .filter(|id| !next.panels.contains_key(*id))
            .cloned()
            .collect();
        replaced.retain(|id| next.panels.contains_key(id));
        if !batch
            .discard
            .keys()
            .all(|id| removed.contains(id) || replaced.contains(id))
        {
            return Err(invalid(
                "discard intent must name removed or replaced panels",
            ));
        }
        guard(Change {
            before: self,
            after: &next,
            removed: &removed,
            replaced: &replaced,
            discard: &batch.discard,
        })?;
        *self = next;
        Ok(removed)
    }

    fn apply(&mut self, operation: &Operation) -> Result<(), DocumentError> {
        match operation {
            Operation::CreatePanel { id, panel, target } => {
                crate::browser::validate_initial_panel(panel)?;
                if self.panels.contains_key(id) {
                    return Err(invalid("panel ID already exists"));
                }
                if panel.kind == PanelKind::Canvas
                    && let Some(canvas) = &panel.canvas
                {
                    if self.canvases.contains_key(canvas) {
                        return Err(invalid("canvas ID already exists"));
                    }
                    self.canvases.insert(canvas.clone(), Canvas::default());
                }
                self.panels.insert(id.clone(), panel.clone());
                self.place(id, target)?;
            }
            Operation::ReplacePanel { id, panel } => {
                let previous = self.panels.get(id).ok_or(gone("panel does not exist"))?;
                if previous.kind == PanelKind::Browser
                    && panel.kind == PanelKind::Browser
                    && previous.fields != panel.fields
                {
                    return Err(invalid("browser tab fields require a browser operation"));
                }
                if previous.kind != PanelKind::Browser {
                    crate::browser::validate_initial_panel(panel)?;
                }
                if let Some(canvas) = &previous.canvas {
                    if !self
                        .canvases
                        .get(canvas)
                        .ok_or(invalid("missing canvas"))?
                        .is_empty()
                    {
                        return Err(invalid("cannot replace a nonempty canvas"));
                    }
                    self.canvases.remove(canvas);
                }
                if panel.kind == PanelKind::Canvas
                    && let Some(canvas) = &panel.canvas
                {
                    if self.canvases.contains_key(canvas) {
                        return Err(invalid("canvas ID already exists"));
                    }
                    self.canvases.insert(canvas.clone(), Canvas::default());
                }
                // The panel ID remains in exactly the same dock/node, and its
                // relations continue to name it. Validation checks new shape.
                let turns = previous.kind != panel.kind;
                self.panels.insert(id.clone(), panel.clone());
                if turns {
                    self.turn_relations_of(id);
                }
            }
            Operation::EditBrowser { id, operation } => {
                let panel = self
                    .panels
                    .get_mut(id)
                    .ok_or(gone("panel does not exist"))?;
                crate::BrowserPanelState::edit(panel, operation)?;
            }
            Operation::MovePanel { id, target } => {
                if !self.panels.contains_key(id) {
                    return Err(gone("panel does not exist"));
                }
                match target {
                    PlacementTarget::Window { window, place }
                        if self.window_panels(window).contains(id)
                            && match place {
                                WindowPlace::Last => true,
                                WindowPlace::After(after) => after == id,
                                WindowPlace::First => false,
                            } =>
                    {
                        return Ok(());
                    }
                    PlacementTarget::Tab { stack, index } if self.single_panel_stack(stack, id) => {
                        return if *index == 0 {
                            Ok(())
                        } else {
                            Err(invalid("tab index is out of range"))
                        };
                    }
                    PlacementTarget::Split { stack, ratio, .. }
                        if self.single_panel_stack(stack, id) =>
                    {
                        return validate_split_ratio(*ratio);
                    }
                    _ => {}
                }
                let mut target = target.clone();
                let split_anchor = match &mut target {
                    PlacementTarget::Split { stack, .. } => Some(stack),
                    _ => None,
                };
                self.detach(id, split_anchor);
                self.place(id, &target)?;
            }
            Operation::ComparePanelPlacement { id, roots } => {
                self.compare_placements(&BTreeSet::from([id.clone()]), roots)?
            }
            Operation::ComparePanelPlacements { panels, roots } => {
                self.compare_placements(panels, roots)?
            }
            Operation::SetSplitRatios { split, ratios } => {
                let dock = self.dock_mut(split).ok_or(gone("split does not exist"))?;
                let Dock::Split {
                    ratios: weights,
                    children,
                    ..
                } = dock
                else {
                    return Err(invalid("dock node is not a split"));
                };
                if ratios.len() != children.len() {
                    return Err(invalid("split weight count does not match children"));
                }
                *weights = normalized(ratios)?;
            }
            Operation::CompareSplitRatios {
                split,
                expected,
                replacement,
            } => {
                if !valid_split_weights(&expected.ratios, expected.children.len())
                    || !valid_split_weights(replacement, expected.children.len())
                {
                    return Err(invalid("invalid conditional split weights"));
                }
                if let Some(Dock::Split {
                    axis,
                    ratios,
                    children,
                    ..
                }) = self.dock_mut(split)
                    && *axis == expected.axis
                    && *ratios == expected.ratios
                    && children.iter().map(Dock::id).eq(&expected.children)
                {
                    ratios.clone_from(replacement);
                }
            }
            Operation::CloseWindow { window } => {
                self.close_window(window)?;
            }
            Operation::CloseRecoverableWindow { window } => {
                let unsupported: Vec<_> = self
                    .panels
                    .iter()
                    .filter(|(_, panel)| {
                        !matches!(
                            panel.kind,
                            PanelKind::Surface | PanelKind::Canvas | PanelKind::Terminal
                        )
                    })
                    .map(|(id, _)| id.clone())
                    .collect();
                self.close_window(window)?;
                if unsupported.iter().any(|id| !self.panels.contains_key(id)) {
                    return Err(invalid("window contains an unsupported recoverable panel"));
                }
            }
            Operation::RemovePanel { id } => self.remove(id)?,
            Operation::CloseRecoverableTerminal { id } => {
                if self
                    .panels
                    .get(id)
                    .is_none_or(|panel| panel.kind != PanelKind::Terminal)
                {
                    return Err(invalid("recoverable close requires a terminal"));
                }
                self.remove(id)?;
            }
            Operation::CompareTerminalClosure {
                closure,
                receipt,
                reopen,
            } => {
                if receipt.sequence == 0 || closure.terminal_panels().next().is_none() {
                    return Err(invalid("invalid terminal closure"));
                }
                self.compare_closure(closure, *reopen, true)?;
            }
            Operation::CompareStatelessClosure { closure, reopen } => {
                self.compare_closure(closure, *reopen, false)?;
            }
            Operation::SetTitle { id, title } => {
                self.panels
                    .get_mut(id)
                    .ok_or(gone("panel does not exist"))?
                    .set_title(title, true);
            }
            Operation::SetAutomaticTerminalTitle { id, title } => {
                if !crate::valid_agent_title(title) {
                    return Err(invalid("invalid automatic terminal title"));
                }
                if let Some(panel) = self.panels.get_mut(id)
                    && panel.allows_automatic_terminal_title()
                {
                    panel.set_title(title, false);
                }
            }
            Operation::CompareTitle {
                id,
                expected,
                replacement,
            } => {
                if expected.len() > 1024 || replacement.len() > 1024 {
                    return Err(invalid("invalid conditional title"));
                }
                if let Some(panel) = self.panels.get_mut(id)
                    && panel.title == *expected
                {
                    panel.set_title(replacement, true);
                }
            }
            Operation::SetPanelWorktree { id, worktree } => {
                self.panels
                    .get_mut(id)
                    .ok_or(gone("panel does not exist"))?
                    .worktree = worktree.clone()
            }
            Operation::SetRelationContextMode { id, mode } => {
                let panel = self
                    .panels
                    .get_mut(id)
                    .ok_or(gone("panel does not exist"))?;
                if !panel.kind.takes_prompts() {
                    return Err(invalid(
                        "only a panel that takes prompts has a context mode",
                    ));
                }
                let field = crate::relations::RELATION_CONTEXT_MODE_FIELD;
                match mode {
                    crate::relations::RelationContextMode::Auto => {
                        panel.fields.remove(field);
                    }
                    mode => {
                        panel.fields.insert(field.into(), mode.as_str().into());
                    }
                }
            }
            Operation::SetReviewSource {
                id,
                worktree,
                source,
            } => {
                let worktrees = &self.worktrees;
                if worktree
                    .as_ref()
                    .is_some_and(|worktree| !worktrees.contains_key(worktree))
                {
                    return Err(gone("worktree does not exist"));
                }
                let panel = self
                    .panels
                    .get_mut(id)
                    .ok_or(gone("panel does not exist"))?;
                if panel.kind != crate::PanelKind::Review {
                    return Err(invalid("only a Review panel has a source"));
                }
                crate::review::retain_sources(&mut panel.fields, |known| {
                    worktrees.keys().any(|worktree| worktree.as_str() == known)
                });
                crate::review::set_source(&mut panel.fields, worktree.as_ref(), source.as_ref());
            }
            Operation::SetNodeRect { canvas, node, rect } => {
                self.canvases
                    .get_mut(canvas)
                    .and_then(|canvas| canvas.nodes.get_mut(node))
                    .ok_or(gone("canvas node does not exist"))?
                    .rect = *rect
            }
            Operation::CompareNodeRect {
                canvas,
                node,
                expected,
                replacement,
            } => {
                if !expected.is_valid() || !replacement.is_valid() {
                    return Err(invalid("invalid conditional canvas geometry"));
                }
                if let Some(node) = self
                    .canvases
                    .get_mut(canvas)
                    .and_then(|canvas| canvas.nodes.get_mut(node))
                {
                    node.rect = node.rect.replace_matching(*expected, *replacement);
                }
            }
            Operation::CompareNodeResize {
                canvas,
                node,
                expected,
                replacement,
                anchors,
                minimum,
            } => {
                if !expected.is_valid() || !replacement.is_valid() {
                    return Err(invalid("invalid conditional canvas resize"));
                }
                if let Some(node) = self
                    .canvases
                    .get_mut(canvas)
                    .and_then(|canvas| canvas.nodes.get_mut(node))
                    && crate::node_minimum(&self.panels, &node.dock) == *minimum
                {
                    node.rect = node.rect.resize_matching(*expected, *replacement, *anchors);
                }
            }
            Operation::CompareSharedBorderResize {
                canvas,
                node,
                side,
                neighbors,
                changes,
            } => {
                if !shared_resize::valid_shared_resize(node, *side, neighbors, changes) {
                    return Err(invalid("invalid conditional shared border resize"));
                }
                if let Some(canvas) = self.canvases.get_mut(canvas)
                    && canvas.shared_resize_is_current(
                        &self.panels,
                        node,
                        *side,
                        neighbors,
                        changes,
                    )
                {
                    canvas.apply_shared_resize(*side, changes);
                }
            }
            Operation::CompareCanvasArrangement {
                canvas,
                entire_canvas,
                changes,
            } => {
                if changes.is_empty()
                    || changes.windows(2).any(|pair| pair[0].node >= pair[1].node)
                    || changes
                        .iter()
                        .any(|change| !change.expected.is_valid() || !change.replacement.is_valid())
                {
                    return Err(invalid("invalid conditional canvas arrangement"));
                }
                if let Some(canvas) = self.canvases.get_mut(canvas)
                    && canvas.arrangement_is_current(&self.panels, *entire_canvas, changes)
                {
                    for change in changes {
                        canvas
                            .nodes
                            .get_mut(&change.node)
                            .expect("guarded arrangement node")
                            .rect = change.replacement;
                    }
                }
            }
            Operation::AddRelation { id, relation } => {
                if self.relations.contains_key(id) {
                    return Err(invalid("relation ID already exists"));
                }
                self.relations.insert(id.clone(), relation.clone());
            }
            Operation::RemoveRelation { id } => {
                self.relations
                    .remove(id)
                    .ok_or(gone("relation does not exist"))?;
            }
            Operation::CompareRelation {
                id,
                expected,
                replacement,
            } => {
                if self.relations.get(id) == expected.as_deref() {
                    match replacement.as_deref().cloned() {
                        Some(relation)
                            if self.may_relate(&relation.from, &relation.to)
                                || expected.is_some() && self.has_ends(&relation) =>
                        {
                            // Connecting what is already connected that way
                            // updates that relation in place.
                            let id = match expected {
                                None => self
                                    .relation_between(&relation.from, &relation.to)
                                    .map_or_else(|| id.clone(), |(existing, _)| existing.clone()),
                                Some(_) => id.clone(),
                            };
                            self.relations.insert(id, relation);
                        }
                        None => {
                            self.relations.remove(id);
                        }
                        _ => {}
                    }
                }
            }
            Operation::AddItem { canvas, item } => self.add_item(canvas, item)?,
            Operation::UpdateItem { canvas, patch } => self.update_item(canvas, patch)?,
            Operation::RemoveItem { canvas, item } => self.remove_item(canvas, item)?,
            Operation::CompareItem {
                canvas,
                expected,
                replacement,
                relations,
            } => self.compare_item(
                canvas,
                expected.as_deref(),
                replacement.as_deref(),
                relations,
            )?,
            Operation::CompareItemFields {
                canvas,
                expected,
                replacement,
            } => self.compare_item_fields(canvas, expected, replacement),
            Operation::SetWorktree { id, worktree } => {
                self.worktrees.insert(id.clone(), worktree.clone());
            }
            Operation::RemoveWorktree { id } => {
                self.worktrees
                    .remove(id)
                    .ok_or(gone("worktree does not exist"))?;
            }
            Operation::ComparePanelRecord {
                id,
                expected,
                replacement,
            } => {
                if !expected.replaceable_without_session()
                    || !replacement.replaceable_without_session()
                {
                    return Err(invalid(
                        "conditional replacement cannot change a session panel",
                    ));
                }
                if self.panels.get(id) == Some(expected) {
                    self.apply(&Operation::ReplacePanel {
                        id: id.clone(),
                        panel: (**replacement).clone(),
                    })?;
                }
            }
            Operation::CompareWorktree {
                id,
                expected,
                replacement,
            } => {
                if !expected.same_lifecycle(replacement) {
                    return Err(invalid(
                        "conditional worktree edits change only color and label",
                    ));
                }
                if self.worktrees.get(id) == Some(expected) {
                    self.worktrees.insert(id.clone(), (**replacement).clone());
                }
            }
        }
        Ok(())
    }

    pub fn split_layout(&self, id: &DockId) -> Option<SplitLayout> {
        let Dock::Split {
            axis,
            ratios,
            children,
            ..
        } = self
            .canvases
            .values()
            .flat_map(|canvas| canvas.nodes.values())
            .find_map(|node| node.dock.find(id))?
        else {
            return None;
        };
        Some(SplitLayout {
            axis: *axis,
            children: children.iter().map(Dock::id).cloned().collect(),
            ratios: ratios.clone(),
        })
    }

    fn dock_mut(&mut self, id: &DockId) -> Option<&mut Dock> {
        self.canvases
            .values_mut()
            .flat_map(|canvas| canvas.nodes.values_mut())
            .find_map(|node| node.dock.find_mut(id))
    }

    fn close_window(&mut self, window: &WindowId) -> Result<(), DocumentError> {
        if window == &WindowId::main() {
            return Err(invalid("main window cannot be closed"));
        }
        let window = self
            .windows
            .get(window)
            .ok_or(gone("window does not exist"))?;
        for panel in window.panels.clone() {
            self.remove(&panel)?;
        }
        Ok(())
    }

    /// The panels that go when `id` is removed: itself, then those on its
    /// canvas. Empty for an unknown panel.
    pub fn removed_with(&self, id: &PanelId) -> Vec<PanelId> {
        let Some(panel) = self.panels.get(id) else {
            return Vec::new();
        };
        let mut removed = vec![id.clone()];
        if let Some(canvas) = panel.canvas.as_ref().and_then(|id| self.canvases.get(id)) {
            for node in canvas.nodes.values() {
                removed.extend(node.dock.panels().cloned());
            }
        }
        removed
    }

    fn remove(&mut self, id: &PanelId) -> Result<(), DocumentError> {
        let panel = self.panels.remove(id).ok_or(gone("panel does not exist"))?;
        self.detach(id, None);
        if let Some(canvas) = panel.canvas
            && let Some(canvas) = self.canvases.remove(&canvas)
        {
            let mut children = Vec::new();
            for node in canvas.nodes.values() {
                children.extend(node.dock.panels().cloned());
            }
            for child in children {
                self.remove(&child)?;
            }
        }
        self.keep_live_relations();
        Ok(())
    }

    fn detach(&mut self, id: &PanelId, mut split_anchor: Option<&mut DockId>) {
        let mut without =
            |dock| without_panels_tracking_split(dock, &|panel| panel == id, &mut split_anchor);
        for window in self.windows.values_mut() {
            window.panels.retain(|panel| panel != id);
        }
        self.windows
            .retain(|window, value| window == &WindowId::main() || !value.panels.is_empty());
        for canvas in self.canvases.values_mut() {
            canvas
                .nodes
                .retain(|_, node| match without(node.dock.clone()) {
                    Some(dock) => {
                        node.dock = dock;
                        true
                    }
                    None => false,
                });
        }
    }

    fn single_panel_stack(&self, stack: &DockId, panel: &PanelId) -> bool {
        self.canvases
            .values()
            .flat_map(|canvas| canvas.nodes.values())
            .any(|node| node.dock.holds_only(stack, panel))
    }

    /// A window's panels in the order they joined; empty for a window that is
    /// not there.
    pub fn window_panels(&self, window: &WindowId) -> &[PanelId] {
        self.windows
            .get(window)
            .map_or(&[], |window| window.panels.as_slice())
    }

    fn place(&mut self, id: &PanelId, target: &PlacementTarget) -> Result<(), DocumentError> {
        match target {
            PlacementTarget::Window { window, place } => {
                let panels = &mut self.windows.entry(window.clone()).or_default().panels;
                let index = match place {
                    WindowPlace::First => 0,
                    WindowPlace::Last => panels.len(),
                    WindowPlace::After(after) => panels
                        .iter()
                        .position(|panel| panel == after)
                        .map_or(panels.len(), |index| index + 1),
                };
                panels.insert(index, id.clone());
            }
            PlacementTarget::CanvasNode {
                canvas,
                node,
                stack,
                rect,
            } => {
                let canvas = self
                    .canvases
                    .get_mut(canvas)
                    .ok_or(gone("canvas does not exist"))?;
                if canvas.nodes.contains_key(node) {
                    return Err(invalid("canvas node already exists"));
                }
                let creation = canvas.next_creation();
                canvas.nodes.insert(
                    node.clone(),
                    CanvasNode {
                        rect: *rect,
                        dock: Dock::Stack {
                            id: stack.clone(),
                            panels: vec![id.clone()],
                        },
                        creation,
                    },
                );
            }
            PlacementTarget::Tab { .. } | PlacementTarget::Split { .. } => {
                for canvas in self.canvases.values_mut() {
                    for node in canvas.nodes.values_mut() {
                        if node.dock.insert(target, id)? {
                            return Ok(());
                        }
                    }
                }
                return Err(gone("target stack does not exist"));
            }
        }
        Ok(())
    }
}
