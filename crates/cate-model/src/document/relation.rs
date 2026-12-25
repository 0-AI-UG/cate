//! Relations as the document holds them: directed lines and what they may
//! start and end at. What flows along them is in [`crate::relations`].

use super::*;
use std::collections::BTreeSet;

/// An area's two junctions: what flows into the area, and what flows out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AreaPort {
    In,
    Out,
}

/// What a relation can start or end at. An area's two ports are two ends.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum RelationEnd {
    Panel { id: PanelId },
    Note { id: NoteId },
    Skill { id: CanvasSkillId },
    Area { id: AreaId, port: AreaPort },
}

impl From<PanelId> for RelationEnd {
    fn from(id: PanelId) -> Self {
        Self::Panel { id }
    }
}

impl RelationEnd {
    /// The panel here, if it is one.
    pub fn panel(&self) -> Option<&PanelId> {
        match self {
            Self::Panel { id } => Some(id),
            _ => None,
        }
    }

    fn item(&self) -> Option<CanvasItemId> {
        Some(match self {
            Self::Panel { .. } => return None,
            Self::Note { id } => CanvasItemId::Note { id: id.clone() },
            Self::Skill { id } => CanvasItemId::Skill { id: id.clone() },
            Self::Area { id, .. } => CanvasItemId::Area { id: id.clone() },
        })
    }

    pub fn same_thing(&self, other: &Self) -> bool {
        self.panel() == other.panel() && self.item() == other.item()
    }
}

/// A line along which context flows from `from` to `to`. Two ends share at
/// most one relation in each direction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Relation {
    pub from: RelationEnd,
    pub to: RelationEnd,
    /// The sides of a panel, note or skill the curve leaves and enters by; a
    /// port has its own.
    pub from_side: Option<Side>,
    pub to_side: Option<Side>,
    /// Where the drawn curve passes at its midpoint.
    pub waypoint: Option<Point>,
}

impl PanelKind {
    /// Whether panels of this kind give context.
    pub fn takes_part_in_relations(self) -> bool {
        matches!(
            self,
            Self::Terminal | Self::Editor | Self::Browser | Self::Review
        )
    }
}

impl Canvas {
    /// Whether the end is an item of this canvas.
    pub(super) fn has_end(&self, end: &RelationEnd) -> bool {
        end.item().is_some_and(|item| self.has_item(&item))
    }
}

fn invalid(reason: &'static str) -> DocumentError {
    DocumentError::InvalidDocument(reason)
}

impl Document {
    fn has_end(&self, end: &RelationEnd) -> bool {
        match end {
            RelationEnd::Panel { id } => self.panels.contains_key(id),
            end => end.item().is_some_and(|item| self.has_item(&item)),
        }
    }

    pub(super) fn has_ends(&self, relation: &Relation) -> bool {
        self.has_end(&relation.from) && self.has_end(&relation.to)
    }

    /// The relation that leads from `from` to `to`.
    pub fn relation_between(
        &self,
        from: &RelationEnd,
        to: &RelationEnd,
    ) -> Option<(&RelationId, &Relation)> {
        let mut relations = self.relations.iter();
        relations.find(|(_, relation)| &relation.from == from && &relation.to == to)
    }

    /// Whether context can flow from `from` to `to`. Panels that take part,
    /// notes, skills and areas give it; terminals and areas receive it. A
    /// Surface may do both until a person picks what it becomes.
    pub fn may_relate(&self, from: &RelationEnd, to: &RelationEnd) -> bool {
        let kind = |end: &RelationEnd| Some(self.panels.get(end.panel()?)?.kind);
        let gives = kind(from)
            .is_none_or(|kind| kind.takes_part_in_relations() || kind == PanelKind::Surface);
        let receives = match to {
            RelationEnd::Panel { .. } => {
                kind(to).is_some_and(|kind| kind.takes_prompts() || kind == PanelKind::Surface)
            }
            RelationEnd::Area { .. } => true,
            RelationEnd::Note { .. } | RelationEnd::Skill { .. } => false,
        };
        self.has_end(from) && self.has_end(to) && !from.same_thing(to) && gives && receives
    }

    /// The direction a person means by connecting `a` to `b`: from `a` to `b`,
    /// or the other way round when only `a` can receive.
    pub fn relation_way<'a>(
        &self,
        a: &'a RelationEnd,
        b: &'a RelationEnd,
    ) -> Option<(&'a RelationEnd, &'a RelationEnd)> {
        [(a, b), (b, a)]
            .into_iter()
            .find(|(from, to)| self.may_relate(from, to))
    }

    pub(super) fn keep_live_relations(&mut self) {
        let mut relations = std::mem::take(&mut self.relations);
        relations.retain(|_, relation| self.has_ends(relation));
        self.relations = relations;
    }

    /// Puts back relations whose ends are there and not related again.
    pub(super) fn restore_relations(&mut self, relations: &BTreeMap<RelationId, Relation>) {
        for (id, relation) in relations {
            if self.has_ends(relation)
                && !self.relations.contains_key(id)
                && self
                    .relation_between(&relation.from, &relation.to)
                    .is_none()
            {
                self.relations.insert(id.clone(), relation.clone());
            }
        }
    }

    /// Keeps the lines of `panel` right once it became another kind: one that
    /// cannot run its way any more is turned round, or removed when it could
    /// not run that way either.
    pub(super) fn turn_relations_of(&mut self, panel: &PanelId) {
        let ours = |end: &RelationEnd| end.panel() == Some(panel);
        let wrong: Vec<_> = self
            .relations
            .iter()
            .filter(|(_, line)| ours(&line.from) || ours(&line.to))
            .filter(|(_, line)| !self.may_relate(&line.from, &line.to))
            .map(|(id, line)| (id.clone(), line.clone()))
            .collect();
        for (id, line) in wrong {
            self.relations.remove(&id);
            if self.may_relate(&line.to, &line.from)
                && self.relation_between(&line.to, &line.from).is_none()
            {
                let turned = Relation {
                    from: line.to,
                    to: line.from,
                    from_side: line.to_side,
                    to_side: line.from_side,
                    waypoint: line.waypoint,
                };
                self.relations.insert(id, turned);
            }
        }
    }

    /// Whether `next` has only relations this document had or that may be
    /// drawn. The kinds of panels decide it, so it is checked as an edit is
    /// made and not on what is stored.
    pub fn may_become(&self, next: &Self) -> bool {
        next.relations.iter().all(|(id, line)| {
            let known = self.relations.get(id);
            known.is_some_and(|known| known.from == line.from && known.to == line.to)
                || next.may_relate(&line.from, &line.to)
        })
    }

    pub(super) fn validate_relations(&self) -> Result<(), DocumentError> {
        let mut pairs = BTreeSet::new();
        for relation in self.relations.values() {
            let receives = matches!(
                relation.to,
                RelationEnd::Panel { .. } | RelationEnd::Area { .. }
            );
            if !self.has_ends(relation) {
                return Err(DocumentError::Gone("an end of the relation does not exist"));
            }
            if !receives
                || relation.from.same_thing(&relation.to)
                || relation
                    .waypoint
                    .is_some_and(|point| !point.x.is_finite() || !point.y.is_finite())
            {
                return Err(invalid("invalid relation"));
            }
            if !pairs.insert((&relation.from, &relation.to)) {
                return Err(invalid("relation ends are already connected"));
            }
        }
        Ok(())
    }
}
