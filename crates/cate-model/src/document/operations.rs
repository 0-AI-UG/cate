use super::{validation::valid_split_weights, *};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PlacementTarget {
    Tab {
        stack: DockId,
        index: usize,
    },
    Window {
        window: WindowId,
        stack: DockId,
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
                        .nodes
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
                // The panel ID remains in exactly the same dock/node and every
                // relation continues to name it. Validation checks new shape.
                self.panels.insert(id.clone(), panel.clone());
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
                    && children.iter().map(node_id).eq(&expected.children)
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
                            if self.panels.contains_key(&relation.from)
                                && self.panels.contains_key(&relation.to) =>
                        {
                            // Connecting an already connected pair again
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
        fn find<'a>(dock: &'a Dock, id: &DockId) -> Option<&'a Dock> {
            if node_id(dock) == id {
                return Some(dock);
            }
            match dock {
                Dock::Split { children, .. } => children.iter().find_map(|child| find(child, id)),
                Dock::Stack { .. } => None,
            }
        }
        let Dock::Split {
            axis,
            ratios,
            children,
            ..
        } = self
            .windows
            .values()
            .filter_map(|window| window.dock.as_ref())
            .chain(
                self.canvases
                    .values()
                    .flat_map(|canvas| canvas.nodes.values().map(|node| &node.dock)),
            )
            .find_map(|dock| find(dock, id))?
        else {
            return None;
        };
        Some(SplitLayout {
            axis: *axis,
            children: children.iter().map(node_id).cloned().collect(),
            ratios: ratios.clone(),
        })
    }

    fn dock_mut(&mut self, id: &DockId) -> Option<&mut Dock> {
        for window in self.windows.values_mut() {
            if let Some(dock) = &mut window.dock
                && let Some(found) = find_mut(dock, id)
            {
                return Some(found);
            }
        }
        for canvas in self.canvases.values_mut() {
            for node in canvas.nodes.values_mut() {
                if let Some(found) = find_mut(&mut node.dock, id) {
                    return Some(found);
                }
            }
        }
        None
    }

    fn close_window(&mut self, window: &WindowId) -> Result<(), DocumentError> {
        if window == &WindowId::main() {
            return Err(invalid("main window cannot be closed"));
        }
        let window = self
            .windows
            .get(window)
            .ok_or(gone("window does not exist"))?;
        let mut panels = Vec::new();
        if let Some(dock) = &window.dock {
            collect(dock, &mut panels);
        }
        for panel in panels {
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
                collect(&node.dock, &mut removed);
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
                collect(&node.dock, &mut children);
            }
            for child in children {
                self.remove(&child)?;
            }
        }
        self.relations
            .retain(|_, relation| &relation.from != id && &relation.to != id);
        Ok(())
    }

    fn detach(&mut self, id: &PanelId, mut split_anchor: Option<&mut DockId>) {
        let mut without =
            |dock| without_panels_tracking_split(dock, &|panel| panel == id, &mut split_anchor);
        for window in self.windows.values_mut() {
            window.dock = window.dock.take().and_then(&mut without);
        }
        self.windows
            .retain(|window, value| window == &WindowId::main() || value.dock.is_some());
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
        fn matches(dock: &Dock, stack: &DockId, panel: &PanelId) -> bool {
            match dock {
                Dock::Stack { id, panels } => {
                    id == stack && panels.as_slice() == std::slice::from_ref(panel)
                }
                Dock::Split { children, .. } => {
                    children.iter().any(|dock| matches(dock, stack, panel))
                }
            }
        }
        self.windows
            .values()
            .filter_map(|window| window.dock.as_ref())
            .any(|dock| matches(dock, stack, panel))
            || self
                .canvases
                .values()
                .flat_map(|canvas| canvas.nodes.values())
                .any(|node| matches(&node.dock, stack, panel))
    }

    fn place(&mut self, id: &PanelId, target: &PlacementTarget) -> Result<(), DocumentError> {
        match target {
            PlacementTarget::Window { window, stack } => {
                let window = self
                    .windows
                    .entry(window.clone())
                    .or_insert(Window { dock: None });
                if window.dock.is_some() {
                    return Err(invalid("window already has a dock"));
                }
                window.dock = Some(Dock::Stack {
                    id: stack.clone(),
                    panels: vec![id.clone()],
                });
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
                for window in self.windows.values_mut() {
                    if let Some(dock) = &mut window.dock
                        && insert(dock, target, id)?
                    {
                        return Ok(());
                    }
                }
                for canvas in self.canvases.values_mut() {
                    for node in canvas.nodes.values_mut() {
                        if insert(&mut node.dock, target, id)? {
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

fn node_id(dock: &Dock) -> &DockId {
    match dock {
        Dock::Stack { id, .. } | Dock::Split { id, .. } => id,
    }
}
fn find_mut<'a>(dock: &'a mut Dock, id: &DockId) -> Option<&'a mut Dock> {
    if node_id(dock) == id {
        return Some(dock);
    }
    if let Dock::Split { children, .. } = dock {
        for child in children {
            if let Some(found) = find_mut(child, id) {
                return Some(found);
            }
        }
    }
    None
}
fn normalized(weights: &[f64]) -> Result<Vec<f64>, DocumentError> {
    if weights.len() < 2
        || weights
            .iter()
            .any(|weight| !weight.is_finite() || *weight <= 0.0)
    {
        return Err(invalid("split weights must be positive and finite"));
    }
    // Scale before summing, so valid large weights cannot overflow the sum.
    let maximum = weights.iter().copied().fold(0.0, f64::max);
    let total: f64 = weights.iter().map(|weight| weight / maximum).sum();
    let result: Vec<_> = weights
        .iter()
        .map(|weight| weight / maximum / total)
        .collect();
    if result
        .iter()
        .any(|weight| *weight <= 0.0 || !weight.is_finite())
    {
        return Err(invalid("normalized split weights are not representable"));
    }
    Ok(result)
}
fn validate_split_ratio(ratio: f64) -> Result<(), DocumentError> {
    if 0.0 < ratio && ratio < 1.0 {
        Ok(())
    } else {
        Err(invalid("split ratio must be between zero and one"))
    }
}
fn equal_weights(count: usize) -> Vec<f64> {
    vec![1.0 / count as f64; count]
}

fn insert(
    dock: &mut Dock,
    target: &PlacementTarget,
    panel: &PanelId,
) -> Result<bool, DocumentError> {
    if let PlacementTarget::Split {
        stack,
        new_stack,
        split,
        axis,
        ratio,
        before,
    } = target
    {
        validate_split_ratio(*ratio)?;
        if node_id(dock) == stack {
            let new = Dock::Stack {
                id: new_stack.clone(),
                panels: vec![panel.clone()],
            };
            if let Dock::Split {
                axis: current,
                ratios,
                children,
                ..
            } = dock
                && current == axis
            {
                // Same-direction splits stay flat and all siblings become
                // equal, like legacy (three panes become a third each).
                let at = if *before { 0 } else { children.len() };
                children.insert(at, new);
                *ratios = equal_weights(children.len());
            } else {
                let old = dock.clone();
                let children = if *before {
                    vec![new, old]
                } else {
                    vec![old, new]
                };
                *dock = Dock::Split {
                    id: split.clone(),
                    axis: *axis,
                    ratios: vec![*ratio, 1.0 - ratio],
                    children,
                };
            }
            return Ok(true);
        }
    }
    match dock {
        Dock::Stack { id, panels } => {
            if let PlacementTarget::Tab { stack, index } = target
                && stack == id
            {
                if *index > panels.len() {
                    return Err(invalid("tab index is out of range"));
                }
                panels.insert(*index, panel.clone());
                return Ok(true);
            }
        }
        Dock::Split {
            axis,
            ratios,
            children,
            ..
        } => {
            if let PlacementTarget::Split {
                stack,
                new_stack,
                axis: requested,
                before,
                ..
            } = target
                && axis == requested
                && let Some(index) = children.iter().position(|child| {
                    node_id(child) == stack
                        && !matches!(child,Dock::Split{axis,..} if axis==requested)
                })
            {
                let at = if *before { index } else { index + 1 };
                children.insert(
                    at,
                    Dock::Stack {
                        id: new_stack.clone(),
                        panels: vec![panel.clone()],
                    },
                );
                *ratios = equal_weights(children.len());
                return Ok(true);
            }
            for child in children {
                if insert(child, target, panel)? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

pub(super) fn without_panels(dock: Dock, selected: &impl Fn(&PanelId) -> bool) -> Option<Dock> {
    without_panels_tracking_split(dock, selected, &mut None)
}

fn without_panels_tracking_split(
    dock: Dock,
    selected: &impl Fn(&PanelId) -> bool,
    split_anchor: &mut Option<&mut DockId>,
) -> Option<Dock> {
    match dock {
        Dock::Stack { id, mut panels } => {
            panels.retain(|id| !selected(id));
            (!panels.is_empty()).then_some(Dock::Stack { id, panels })
        }
        Dock::Split {
            id,
            axis,
            ratios,
            children,
        } => {
            let count = children.len();
            let mut kept: Vec<_> = children
                .into_iter()
                .zip(ratios)
                .filter_map(|(child, ratio)| {
                    let same_axis =
                        matches!(&child, Dock::Split { axis: inner, .. } if *inner == axis);
                    without_panels_tracking_split(child, selected, split_anchor)
                        .map(|child| (child, ratio, same_axis))
                })
                .collect();
            if kept.len() <= 1 {
                let (child, _, _) = kept.pop()?;
                if let Some(anchor) = split_anchor.as_deref_mut()
                    && *anchor == id
                {
                    anchor.clone_from(node_id(&child));
                }
                return Some(child);
            }
            let total = if kept.len() == count {
                1.0
            } else {
                kept.iter().map(|(_, weight, _)| weight).sum()
            };
            let mut children = Vec::with_capacity(kept.len());
            let mut ratios = Vec::with_capacity(kept.len());
            let mut merged = false;
            for (child, weight, was_same_axis) in kept {
                let weight = weight / total;
                match child {
                    Dock::Split {
                        id: inner_id,
                        axis: inner_axis,
                        ratios: inner_ratios,
                        children: inner_children,
                    } if !was_same_axis
                        && inner_axis == axis
                        // Preserve nesting when multiplying two positive weights
                        // would create an unrepresentable zero share.
                        && inner_ratios.iter().all(|ratio| ratio * weight > 0.0) =>
                    {
                        if let Some(anchor) = split_anchor.as_deref_mut()
                            && *anchor == inner_id
                        {
                            anchor.clone_from(&id);
                        }
                        merged = true;
                        children.extend(inner_children);
                        ratios.extend(inner_ratios.into_iter().map(|ratio| ratio * weight));
                    }
                    child => {
                        children.push(child);
                        ratios.push(weight);
                    }
                }
            }
            if merged {
                let sum: f64 = ratios.iter().sum();
                for ratio in &mut ratios {
                    *ratio /= sum;
                }
            }
            Some(Dock::Split {
                id,
                axis,
                ratios,
                children,
            })
        }
    }
}
fn collect(dock: &Dock, result: &mut Vec<PanelId>) {
    match dock {
        Dock::Stack { panels, .. } => result.extend(panels.iter().cloned()),
        Dock::Split { children, .. } => {
            for child in children {
                collect(child, result);
            }
        }
    }
}
