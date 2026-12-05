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
            // A pair shares one connection: connecting it again from either
            // end keeps that relation and only takes the new sides.
            if let Some(relation) = &mut change.replacement
                && let Some((id, existing)) =
                    document.relation_between(&relation.from, &relation.to)
            {
                let (from_side, to_side) = if existing.from == relation.from {
                    (relation.from_side, relation.to_side)
                } else {
                    (relation.to_side, relation.from_side)
                };
                *relation = Relation {
                    from_side,
                    to_side,
                    ..existing.clone()
                };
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
