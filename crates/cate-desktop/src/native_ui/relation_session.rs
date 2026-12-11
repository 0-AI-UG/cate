use super::layout_session::editable_epoch;
use cate_client::{EditState, LocalEditId};
use cate_desktop::LocalReconnectSession;
use cate_model::{Batch, CanvasId, EpochId, Operation, Placement, Relation, RelationId};
use tokio::sync::oneshot;

#[cfg(test)]
mod phase4_legacy_relation_edits;

pub(super) struct RelationChange {
    pub epoch: EpochId,
    pub canvas: CanvasId,
    pub id: RelationId,
    pub expected: Option<Relation>,
    pub replacement: Option<Relation>,
}

pub(super) type RelationReply = oneshot::Sender<Result<(), &'static str>>;

struct Pending {
    change: RelationChange,
    edit: LocalEditId,
    reply: RelationReply,
}

#[derive(Default)]
pub(super) struct RelationWrites(Option<Pending>);

impl RelationWrites {
    pub fn submit(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        change: RelationChange,
        reply: RelationReply,
    ) {
        match self.queue(client, change) {
            Ok((edit, change)) => {
                self.0 = Some(Pending {
                    change,
                    edit,
                    reply,
                })
            }
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    fn queue(
        &self,
        client: Option<&mut LocalReconnectSession>,
        mut change: RelationChange,
    ) -> Result<(LocalEditId, RelationChange), &'static str> {
        if self.0.is_some() {
            return Err("A relation change is already being saved.");
        }
        let client = client
            .filter(|client| editable_epoch(client) == Some(&change.epoch))
            .ok_or("The workspace cannot save relation changes right now.")?;
        let document = &client
            .session()
            .core()
            .projection()
            .expect("editable projection")
            .confirmed()
            .document;
        if document.relations.get(&change.id) != change.expected.as_ref() {
            return Err("The relation changed. Reopen it before editing.");
        }
        if change.expected.is_none() {
            let placements = document
                .placements()
                .map_err(|_| "The canvas is unavailable.")?;
            let node = |panel| match placements.get(panel) {
                Some(Placement::Canvas { canvas, node, .. }) if *canvas == change.canvas => {
                    Some(node)
                }
                _ => None,
            };
            let takes_part = |panel| {
                document
                    .panels
                    .get(panel)
                    .is_some_and(|panel: &cate_model::Panel| panel.kind.takes_part_in_relations())
            };
            if let Some(relation) = &change.replacement
                && !(takes_part(&relation.from) && takes_part(&relation.to))
            {
                return Err("Only Terminal, Files, Browser and Review panels can be related.");
            }
            let endpoints = change
                .replacement
                .as_ref()
                .and_then(|relation| node(&relation.from).zip(node(&relation.to)));
            if !endpoints.is_some_and(|(from, to)| from != to) {
                return Err("Choose two panels on different nodes in this canvas.");
            }
            // A pair has one relation: connecting it again keeps that
            // relation with the new sides, turned to the new direction.
            if let Some(relation) = &mut change.replacement
                && let Some((id, existing)) =
                    document.relation_between(&relation.from, &relation.to)
            {
                *relation = reconnected(existing, relation);
                change.id = id.clone();
                change.expected = Some(existing.clone());
            }
        }
        let edit = client
            .submit(Batch {
                operations: vec![Operation::CompareRelation {
                    id: change.id.clone(),
                    expected: change.expected.clone().map(Box::new),
                    replacement: change.replacement.clone().map(Box::new),
                }],
                discard: Default::default(),
            })
            .map_err(|_| "The relation change could not be queued.")?;
        Ok((edit, change))
    }

    pub fn reconcile(&mut self, client: Option<&mut LocalReconnectSession>) {
        let Some(pending) = self.0.as_ref() else {
            return;
        };
        let Some(client) = client else { return };
        let core = client.session().core();
        let Some(projection) = core.projection() else {
            return;
        };
        let snapshot = projection.confirmed();
        let entry = projection.pending().find(|entry| entry.id == pending.edit);
        let rejected = entry.is_some_and(|entry| entry.issue.is_some());
        let waiting = entry.is_some_and(|entry| {
            !matches!(entry.state, EditState::Accepted { sequence, .. } if sequence <= snapshot.sequence)
        });
        let result = if snapshot.epoch != pending.change.epoch {
            Err("The workspace restarted before confirming the relation change.")
        } else if rejected {
            if client.withdraw(pending.edit).is_err() {
                return;
            }
            Err("The runtime rejected the relation change.")
        } else if waiting {
            return;
        } else if snapshot.document.relations.get(&pending.change.id)
            == pending.change.replacement.as_ref()
        {
            Ok(())
        } else {
            Err("The relation changed before this edit could be applied.")
        };
        if let Some(pending) = self.0.take() {
            let _ = pending.reply.send(result);
        }
    }
}

/// Sets how `panel` receives its relation context (legacy
/// `setRelationContextMode`), when the workspace takes edits in `epoch`.
pub fn submit_context_mode(
    client: &mut LocalReconnectSession,
    epoch: &EpochId,
    panel: cate_model::PanelId,
    mode: cate_model::relations::RelationContextMode,
) -> bool {
    if editable_epoch(client) != Some(epoch) {
        return false;
    }
    client
        .submit(Batch {
            operations: vec![Operation::SetRelationContextMode { id: panel, mode }],
            discard: Default::default(),
        })
        .is_ok()
}

/// An existing relation connected again as `requested` (legacy
/// `addRelation`): the same direction keeps it unless new sides are given;
/// the other direction turns it around, keeping its waypoint.
fn reconnected(existing: &Relation, requested: &Relation) -> Relation {
    if existing.from == requested.from
        && requested.from_side.is_none()
        && requested.to_side.is_none()
    {
        return existing.clone();
    }
    Relation {
        from: requested.from.clone(),
        to: requested.to.clone(),
        from_side: requested.from_side,
        to_side: requested.to_side,
        waypoint: existing.waypoint,
    }
}

#[cfg(test)]
mod reconnect_tests {
    use super::reconnected;
    use cate_model::{PanelId, Point, Relation, Side};

    fn relation(from: &str, to: &str, sides: (Option<Side>, Option<Side>)) -> Relation {
        Relation {
            from: PanelId::new(from).unwrap(),
            to: PanelId::new(to).unwrap(),
            from_side: sides.0,
            to_side: sides.1,
            waypoint: None,
        }
    }

    #[test]
    fn connecting_a_pair_again_updates_its_sides() {
        let existing = relation("a", "b", (None, None));
        assert_eq!(
            reconnected(&existing, &relation("a", "b", (None, None))),
            existing
        );
        let sides = (Some(Side::Right), Some(Side::Left));
        assert_eq!(
            reconnected(&existing, &relation("a", "b", sides)),
            relation("a", "b", sides)
        );
    }

    #[test]
    fn turns_a_relation_around_when_the_pair_is_connected_the_other_way() {
        let mut existing = relation("a", "b", (Some(Side::Right), Some(Side::Left)));
        existing.waypoint = Some(Point { x: 5.0, y: 6.0 });
        let turned = reconnected(&existing, &relation("b", "a", (Some(Side::Top), None)));
        let mut expected = relation("b", "a", (Some(Side::Top), None));
        expected.waypoint = existing.waypoint;
        assert_eq!(turned, expected);
        let back = reconnected(&turned, &relation("a", "b", (None, None)));
        let mut expected = relation("a", "b", (None, None));
        expected.waypoint = existing.waypoint;
        assert_eq!(back, expected);
    }
}
