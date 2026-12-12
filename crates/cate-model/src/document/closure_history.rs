use super::{
    operations::without_panels,
    placement_history::{Root, same_dock},
    *,
};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelClosure {
    panels: BTreeMap<PanelId, Panel>,
    canvases: BTreeMap<CanvasId, Canvas>,
    roots: Vec<PlacementRootChange>,
    relations: BTreeMap<RelationId, Relation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalCloseReceipt {
    pub epoch: EpochId,
    pub sequence: u64,
}

impl PanelClosure {
    pub fn terminal_panels(&self) -> impl Iterator<Item = (&PanelId, &Panel)> {
        self.panels
            .iter()
            .filter(|(_, panel)| panel.kind == PanelKind::Terminal)
    }
    fn incident(&self, relation: &Relation) -> bool {
        self.panels.contains_key(&relation.from) || self.panels.contains_key(&relation.to)
    }

    fn valid(&self, terminal: bool) -> bool {
        let selected = |id: &PanelId| self.panels.contains_key(id);
        let canvases: BTreeSet<_> = self
            .panels
            .values()
            .filter_map(|panel| panel.canvas.as_ref())
            .collect();
        !self.panels.is_empty()
            && (!terminal
                || self.terminal_panels().next().is_some()
                    && self.panels.values().all(|p| {
                        matches!(
                            p.kind,
                            PanelKind::Surface | PanelKind::Canvas | PanelKind::Terminal
                        )
                    }))
            && canvases.len() == self.canvases.len()
            && self.canvases.keys().all(|id| canvases.contains(id))
            && !self.roots.is_empty()
            && self.roots.len() <= self.panels.len()
            && self
                .roots
                .iter()
                .map(PlacementRootChange::root)
                .collect::<BTreeSet<_>>()
                .len()
                == self.roots.len()
            && self.roots.iter().all(|root| match root.root() {
                Root::Canvas(canvas, _) => !self.canvases.contains_key(&canvas),
                Root::Window(_) => true,
            })
            && self
                .relations
                .values()
                .all(|relation| self.incident(relation))
            && self.canvases.values().all(|canvas| {
                canvas
                    .nodes
                    .values()
                    .all(|node| without_panels(node.dock.clone(), &selected).is_none())
            })
            && self.roots.iter().all(|root| {
                let (closed, open) = root.docks();
                let surviving = open
                    .cloned()
                    .and_then(|dock| without_panels(dock, &selected));
                surviving.as_ref() != open && same_dock(closed, surviving.as_ref())
            })
    }
}

impl Document {
    /// Capture the exact layout and records a confirmed close removed, without
    /// the state of any session.
    pub fn stateless_closure(&self, closed: &Self) -> Option<PanelClosure> {
        self.capture_closure(closed, false)
    }

    pub fn terminal_closure(&self, closed: &Self) -> Option<PanelClosure> {
        self.capture_closure(closed, true)
    }

    fn capture_closure(&self, closed: &Self, terminal: bool) -> Option<PanelClosure> {
        let panels: BTreeMap<_, _> = self
            .panels
            .iter()
            .filter(|(id, _)| !closed.panels.contains_key(*id))
            .map(|(id, panel)| (id.clone(), panel.clone()))
            .collect();
        if panels.is_empty() {
            return None;
        }
        let canvases: BTreeMap<_, _> = panels
            .values()
            .filter_map(|panel| {
                let id = panel.canvas.as_ref()?;
                Some((id.clone(), self.canvases.get(id)?.clone()))
            })
            .collect();
        let placements = self.placements().ok()?;
        let roots: BTreeSet<_> = panels
            .keys()
            .filter_map(|id| placements.get(id).map(Root::from))
            .filter(|root| match root {
                Root::Canvas(canvas, _) => !canvases.contains_key(canvas),
                Root::Window(_) => true,
            })
            .collect();
        let mut closure = PanelClosure {
            panels,
            canvases,
            roots: roots
                .into_iter()
                .map(|root| PlacementRootChange::capture(root, self, closed))
                .collect(),
            relations: BTreeMap::new(),
        };
        closure.relations = self
            .relations
            .iter()
            .filter(|(_, relation)| closure.incident(relation))
            .map(|(id, relation)| (id.clone(), relation.clone()))
            .collect();
        closure.valid(terminal).then_some(closure)
    }

    pub(super) fn compare_closure(
        &mut self,
        closure: &PanelClosure,
        reopen: bool,
        terminal: bool,
    ) -> Result<(), DocumentError> {
        let roots = if reopen {
            closure.roots.clone()
        } else {
            closure
                .roots
                .iter()
                .cloned()
                .map(PlacementRootChange::reversed)
                .collect()
        };
        if roots.iter().any(|root| !root.matches(self)) {
            return Ok(());
        }
        let mut candidate = self.clone();
        if reopen {
            if closure.panels.keys().any(|id| self.panels.contains_key(id))
                || closure
                    .canvases
                    .keys()
                    .any(|id| self.canvases.contains_key(id))
            {
                return Ok(());
            }
            // A worktree discarded since does not keep its panels away: they
            // come back in the workspace's main checkout.
            candidate
                .panels
                .extend(closure.panels.iter().map(|(id, panel)| {
                    let mut panel = panel.clone();
                    panel
                        .worktree
                        .take_if(|worktree| !self.worktrees.contains_key(worktree));
                    (id.clone(), panel)
                }));
            candidate.canvases.extend(closure.canvases.clone());
            for (id, relation) in &closure.relations {
                if candidate.panels.contains_key(&relation.from)
                    && candidate.panels.contains_key(&relation.to)
                {
                    candidate
                        .relations
                        .entry(id.clone())
                        .or_insert_with(|| relation.clone());
                }
            }
        } else {
            if closure
                .panels
                .iter()
                .any(|(id, panel)| self.panels.get(id) != Some(panel))
                || closure
                    .canvases
                    .iter()
                    .any(|(id, canvas)| self.canvases.get(id) != Some(canvas))
                || !self
                    .relations
                    .iter()
                    .filter(|(_, relation)| closure.incident(relation))
                    .eq(closure.relations.iter())
            {
                return Ok(());
            }
            candidate
                .panels
                .retain(|id, _| !closure.panels.contains_key(id));
            candidate
                .canvases
                .retain(|id, _| !closure.canvases.contains_key(id));
            candidate
                .relations
                .retain(|_, relation| !closure.incident(relation));
        }
        for root in &roots {
            root.restore(&mut candidate);
        }
        // Validate dock structure before inspecting the restoration payload.
        if candidate.validate().is_err() {
            return Ok(());
        }
        if !closure.valid(terminal) {
            return Err(DocumentError::InvalidOperation("invalid panel closure"));
        }
        *self = candidate;
        Ok(())
    }
}
