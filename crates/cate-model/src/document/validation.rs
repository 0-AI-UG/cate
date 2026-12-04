use super::*;
use std::collections::BTreeSet;

const MAX_PANELS: usize = 4096;
const MAX_DOCK_DEPTH: usize = 64;

pub(super) fn valid_split_weights(ratios: &[f64], children: usize) -> bool {
    (2..=MAX_PANELS).contains(&children)
        && ratios.len() == children
        && ratios.iter().all(|ratio| ratio.is_finite() && *ratio > 0.0)
        && (ratios.iter().sum::<f64>() - 1.0).abs() <= 1e-9
}

fn invalid(reason: &'static str) -> DocumentError {
    DocumentError::InvalidDocument(reason)
}

impl Document {
    /// Validate structural invariants; panel-field/resource guards are supplied
    /// separately by owning modules at the mutation/persistence boundary.
    pub fn validate(&self) -> Result<(), DocumentError> {
        self.checked_placements().map(|_| ())
    }

    fn checked_placements(&self) -> Result<BTreeMap<PanelId, Placement>, DocumentError> {
        if self.panels.len() > MAX_PANELS
            || self.windows.len() > MAX_PANELS + 1
            || self.canvases.len() > MAX_PANELS
            || self.relations.len() > MAX_PANELS * 16
            || self.worktrees.len() > MAX_PANELS
        {
            return Err(invalid("document exceeds structural limits"));
        }
        if !self.windows.contains_key(&WindowId::main()) {
            return Err(invalid("main window is missing"));
        }
        let mut placements = BTreeMap::new();
        let mut docks = BTreeSet::new();
        for (id, window) in &self.windows {
            if let Some(dock) = &window.dock {
                visit(dock, 0, &mut docks, &mut |panel, stack, index| {
                    if placements
                        .insert(
                            panel.clone(),
                            Placement::Window {
                                window: id.clone(),
                                stack: stack.clone(),
                                index,
                            },
                        )
                        .is_some()
                    {
                        return Err(invalid("panel has multiple placements"));
                    }
                    Ok(())
                })?;
            } else if id != &WindowId::main() {
                return Err(invalid("empty detached window"));
            }
        }
        let mut nodes = BTreeSet::new();
        let mut canvas_owners = BTreeSet::new();
        for panel in self.panels.values() {
            if panel.title.len() > 1024 || panel.fields.len() > 128 {
                return Err(invalid("invalid panel record"));
            }
            if panel
                .worktree
                .as_ref()
                .is_some_and(|id| !self.worktrees.contains_key(id))
            {
                return Err(invalid("panel references missing worktree"));
            }
            match (&panel.kind, &panel.canvas) {
                (PanelKind::Canvas, Some(canvas))
                    if self.canvases.contains_key(canvas)
                        && canvas_owners.insert(canvas.clone()) => {}
                (PanelKind::Canvas, _) | (_, Some(_)) => {
                    return Err(invalid("invalid canvas ownership"));
                }
                _ => {}
            }
        }
        if canvas_owners.len() != self.canvases.len() {
            return Err(invalid("canvas has no owning panel"));
        }
        for (canvas_id, canvas) in &self.canvases {
            if canvas.nodes.len() > MAX_PANELS {
                return Err(invalid("too many canvas nodes"));
            }
            for (node_id, node) in &canvas.nodes {
                if !nodes.insert(node_id.clone()) || !node.rect.is_valid() {
                    return Err(invalid("invalid or duplicate canvas node"));
                }
                visit(&node.dock, 0, &mut docks, &mut |panel, stack, index| {
                    if self
                        .panels
                        .get(panel)
                        .is_some_and(|panel| panel.kind == PanelKind::Canvas)
                    {
                        return Err(invalid("canvas cannot be placed on a canvas"));
                    }
                    if placements
                        .insert(
                            panel.clone(),
                            Placement::Canvas {
                                canvas: canvas_id.clone(),
                                node: node_id.clone(),
                                stack: stack.clone(),
                                index,
                            },
                        )
                        .is_some()
                    {
                        return Err(invalid("panel has multiple placements"));
                    }
                    Ok(())
                })?;
            }
        }
        if placements.len() != self.panels.len()
            || placements.keys().any(|id| !self.panels.contains_key(id))
        {
            return Err(invalid("each panel must have exactly one placement"));
        }
        self.validate_relations()?;
        for worktree in self.worktrees.values() {
            if worktree.path.is_empty()
                || worktree.path.len() > 32768
                || worktree.color.len() > 128
                || worktree
                    .label
                    .as_ref()
                    .is_some_and(|label| label.len() > 1024)
                || worktree.pr_number == Some(0)
            {
                return Err(invalid("invalid worktree metadata"));
            }
        }
        Ok(placements)
    }

    fn validate_relations(&self) -> Result<(), DocumentError> {
        let mut incoming = BTreeMap::<&PanelId, usize>::new();
        let mut outgoing = BTreeMap::<&PanelId, BTreeSet<&PanelId>>::new();
        for relation in self.relations.values() {
            if relation.from == relation.to
                || !self.panels.contains_key(&relation.from)
                || !self.panels.contains_key(&relation.to)
                || relation
                    .label
                    .as_ref()
                    .is_some_and(|label| label.len() > MAX_RELATION_LABEL_BYTES)
                || relation
                    .waypoint
                    .is_some_and(|point| !point.x.is_finite() || !point.y.is_finite())
            {
                return Err(invalid("invalid panel relation"));
            }
            if !self.panels[&relation.from].kind.takes_part_in_relations()
                || !self.panels[&relation.to].kind.takes_part_in_relations()
            {
                return Err(invalid(
                    "only panels that take part in relations can be related",
                ));
            }
            if !outgoing
                .entry(&relation.from)
                .or_default()
                .insert(&relation.to)
            {
                return Err(invalid("panel relation endpoints are already connected"));
            }
            incoming.entry(&relation.from).or_default();
            *incoming.entry(&relation.to).or_default() += 1;
        }

        // Remove panels in topological order without recursing through the graph.
        let mut ready: Vec<_> = incoming
            .iter()
            .filter_map(|(&panel, &count)| (count == 0).then_some(panel))
            .collect();
        let mut visited = 0;
        while let Some(panel) = ready.pop() {
            visited += 1;
            for &target in outgoing.get(panel).into_iter().flatten() {
                let count = incoming.get_mut(target).expect("indexed relation endpoint");
                *count -= 1;
                if *count == 0 {
                    ready.push(target);
                }
            }
        }
        if visited != incoming.len() {
            return Err(invalid("panel relations contain a cycle"));
        }
        Ok(())
    }

    pub fn placements(&self) -> Result<BTreeMap<PanelId, Placement>, DocumentError> {
        self.checked_placements()
    }
}

fn visit(
    dock: &Dock,
    depth: usize,
    ids: &mut BTreeSet<DockId>,
    visitor: &mut impl FnMut(&PanelId, &DockId, usize) -> Result<(), DocumentError>,
) -> Result<(), DocumentError> {
    if depth >= MAX_DOCK_DEPTH {
        return Err(invalid("dock nesting exceeds limit"));
    }
    match dock {
        Dock::Stack { id, panels } => {
            if !ids.insert(id.clone()) || panels.is_empty() || panels.len() > MAX_PANELS {
                return Err(invalid("invalid dock stack"));
            }
            for (index, panel) in panels.iter().enumerate() {
                visitor(panel, id, index)?;
            }
        }
        Dock::Split {
            id,
            ratios,
            children,
            ..
        } => {
            if !ids.insert(id.clone()) || !valid_split_weights(ratios, children.len()) {
                return Err(invalid("invalid dock split"));
            }
            for child in children {
                visit(child, depth + 1, ids, visitor)?;
            }
        }
    }
    Ok(())
}
