//! The dock tree: the shared one of a canvas node, and the one in which a
//! client arranges a window's panels for itself.

use super::*;

fn invalid(reason: &'static str) -> DocumentError {
    DocumentError::InvalidOperation(reason)
}

impl Dock {
    pub fn id(&self) -> &DockId {
        match self {
            Self::Stack { id, .. } | Self::Split { id, .. } => id,
        }
    }

    /// Every panel, in tree order.
    pub fn panels(&self) -> impl Iterator<Item = &PanelId> {
        self.stacks().into_iter().flat_map(|(_, panels)| panels)
    }

    /// Every stack with its panels, in tree order.
    pub fn stacks(&self) -> Vec<(&DockId, &[PanelId])> {
        match self {
            Self::Stack { id, panels } => vec![(id, panels)],
            Self::Split { children, .. } => children.iter().flat_map(Self::stacks).collect(),
        }
    }

    /// The stack showing `panel`, and the panel's index there.
    pub fn stack_of(&self, panel: &PanelId) -> Option<(&DockId, usize)> {
        self.stacks().into_iter().find_map(|(stack, panels)| {
            let index = panels.iter().position(|id| id == panel)?;
            Some((stack, index))
        })
    }

    pub fn find(&self, id: &DockId) -> Option<&Self> {
        if self.id() == id {
            return Some(self);
        }
        match self {
            Self::Split { children, .. } => children.iter().find_map(|child| child.find(id)),
            Self::Stack { .. } => None,
        }
    }

    pub(super) fn find_mut(&mut self, id: &DockId) -> Option<&mut Self> {
        if self.id() == id {
            return Some(self);
        }
        match self {
            Self::Split { children, .. } => {
                children.iter_mut().find_map(|child| child.find_mut(id))
            }
            Self::Stack { .. } => None,
        }
    }

    pub(super) fn holds_only(&self, stack: &DockId, panel: &PanelId) -> bool {
        matches!(self.find(stack), Some(Self::Stack { panels, .. })
            if panels.as_slice() == std::slice::from_ref(panel))
    }

    /// The tree without `panel`: an emptied stack goes, and a split left with
    /// one child becomes that child. `None` when nothing is left.
    pub fn without(self, panel: &PanelId) -> Option<Self> {
        without_panels(self, &|id| id == panel)
    }

    /// Puts `panel` at a tab or split `target`, taking it from where the tree
    /// has it; a tab index past the end is the end. `None` when the target is not in the tree, or is gone once the
    /// panel left it.
    pub fn placed(self, panel: &PanelId, target: &PlacementTarget) -> Option<Self> {
        let mut target = target.clone();
        match &target {
            PlacementTarget::Tab { stack, .. } | PlacementTarget::Split { stack, .. }
                if self.holds_only(stack, panel) =>
            {
                return Some(self);
            }
            PlacementTarget::Tab { .. } | PlacementTarget::Split { .. } => {}
            PlacementTarget::Window { .. } | PlacementTarget::CanvasNode { .. } => return None,
        }
        let mut anchor = match &mut target {
            PlacementTarget::Split { stack, .. } => Some(stack),
            _ => None,
        };
        let mut dock = without_panels_tracking_split(self, &|id| id == panel, &mut anchor)?;
        if let PlacementTarget::Tab { stack, index } = &mut target
            && let Some(Self::Stack { panels, .. }) = dock.find(stack)
        {
            *index = panels.len().min(*index);
        }
        dock.insert(&target, panel).ok()?.then_some(dock)
    }

    /// Sets a split's shares, one positive weight per child. `None` when the
    /// split is not there or the weights do not fit it.
    pub fn resized(mut self, split: &DockId, weights: &[f64]) -> Option<Self> {
        let Self::Split {
            ratios, children, ..
        } = self.find_mut(split)?
        else {
            return None;
        };
        if weights.len() != children.len() {
            return None;
        }
        *ratios = normalized(weights).ok()?;
        Some(self)
    }

    /// Whether the tree is well formed: its nodes and panels are there once,
    /// no stack is empty and every split's shares fit its children.
    pub fn is_valid(&self) -> bool {
        let mut panels = std::collections::BTreeSet::new();
        super::validation::visit(self, 0, &mut Default::default(), &mut |panel, _, _| {
            if panels.insert(panel.clone()) {
                Ok(())
            } else {
                Err(invalid("panel is in the dock twice"))
            }
        })
        .is_ok()
    }

    pub(super) fn insert(
        &mut self,
        target: &PlacementTarget,
        panel: &PanelId,
    ) -> Result<bool, DocumentError> {
        insert(self, target, panel)
    }
}

pub(super) fn normalized(weights: &[f64]) -> Result<Vec<f64>, DocumentError> {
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
pub(super) fn validate_split_ratio(ratio: f64) -> Result<(), DocumentError> {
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
        if dock.id() == stack {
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
                    child.id() == stack && !matches!(child,Dock::Split{axis,..} if axis==requested)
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

pub(super) fn without_panels_tracking_split(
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
                    anchor.clone_from(child.id());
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
