//! Whose edits a Review panel shows. The picked terminal is stored with the
//! panel, one for every checkout it was in, so each window and a restart show
//! the same. A Review opened from a canvas area shows that area's edits only.

use crate::{AreaId, DocumentError, Panel, PanelId, WorktreeId};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// The record field with the source of each checkout: a panel id by worktree
/// id. The workspace folder itself has the empty id.
const SOURCES_FIELD: &str = "sources";
/// The record field with the canvas area a Review is of.
const AREA_FIELD: &str = "area";
/// More checkouts than a workspace has.
const MAX_SOURCES: usize = 1024;

fn key(worktree: Option<&WorktreeId>) -> &str {
    worktree.map_or("", WorktreeId::as_str)
}

/// The terminal that the Review `panel` shows in `worktree`, or None for all.
pub fn review_source(panel: &Panel, worktree: Option<&WorktreeId>) -> Option<PanelId> {
    let source = panel.fields.get(SOURCES_FIELD)?.get(key(worktree))?;
    PanelId::new(source.as_str()?).ok()
}

/// The fields of a new Review panel that shows `source` in `worktree`.
pub fn review_fields(worktree: Option<&WorktreeId>, source: &PanelId) -> BTreeMap<String, Value> {
    let mut fields = BTreeMap::new();
    set_source(&mut fields, worktree, Some(source));
    fields
}

/// The canvas area whose edits the Review `panel` shows, if it is of one.
pub fn review_area(panel: &Panel) -> Option<AreaId> {
    AreaId::new(panel.fields.get(AREA_FIELD)?.as_str()?).ok()
}

/// The fields of a new Review panel of `area`.
pub fn area_review_fields(area: &AreaId) -> BTreeMap<String, Value> {
    [(AREA_FIELD.into(), area.as_str().into())].into()
}

/// The Review `panel` without its area.
pub fn without_area(panel: &Panel) -> Panel {
    let mut panel = panel.clone();
    panel.fields.remove(AREA_FIELD);
    panel
}

pub(crate) fn set_source(
    fields: &mut BTreeMap<String, Value>,
    worktree: Option<&WorktreeId>,
    source: Option<&PanelId>,
) {
    let mut sources = match fields.remove(SOURCES_FIELD) {
        Some(Value::Object(sources)) => sources,
        _ => Map::new(),
    };
    match source {
        Some(source) => sources.insert(key(worktree).into(), source.as_str().into()),
        None => sources.remove(key(worktree)),
    };
    if !sources.is_empty() {
        fields.insert(SOURCES_FIELD.into(), sources.into());
    }
}

/// Forgets the sources of checkouts that `known` does not have.
pub(crate) fn retain_sources(fields: &mut BTreeMap<String, Value>, known: impl Fn(&str) -> bool) {
    if let Some(Value::Object(sources)) = fields.get_mut(SOURCES_FIELD) {
        sources.retain(|worktree, _| worktree.is_empty() || known(worktree));
    }
}

pub(crate) fn validate_fields(fields: &BTreeMap<String, Value>) -> Result<(), DocumentError> {
    let valid = fields.iter().all(|(name, value)| {
        if name == AREA_FIELD {
            return value.as_str().is_some_and(|id| AreaId::new(id).is_ok());
        }
        let Value::Object(sources) = value else {
            return false;
        };
        name == SOURCES_FIELD
            && sources.len() <= MAX_SOURCES
            && sources.iter().all(|(worktree, source)| {
                (worktree.is_empty() || WorktreeId::new(worktree.as_str()).is_ok())
                    && source
                        .as_str()
                        .is_some_and(|source| PanelId::new(source).is_ok())
            })
    });
    if valid {
        Ok(())
    } else {
        Err(DocumentError::InvalidOperation("invalid Review fields"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Batch, Document, Operation, PanelKind, PlacementTarget, WindowId};

    fn worktree(id: &str) -> WorktreeId {
        WorktreeId::new(id).unwrap()
    }

    #[test]
    fn a_review_keeps_the_source_of_every_checkout() {
        let [review, other] = ["review", "terminal"].map(|id| PanelId::new(id).unwrap());
        let [first, second] = ["agent-1", "agent-2"].map(|id| PanelId::new(id).unwrap());
        let feature = worktree("feature");
        let mut document = Document::default();
        let mut apply = |operation| {
            let batch = Batch {
                operations: vec![operation],
                discard: Default::default(),
            };
            document.apply_batch(&batch, |_| Ok(()))?;
            Ok::<_, DocumentError>(document.panels.get(&review).cloned())
        };
        let create = |id: &PanelId, kind| Operation::CreatePanel {
            id: id.clone(),
            panel: Panel {
                kind,
                title: "Panel".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::window(WindowId::new(id.as_str()).unwrap()),
        };
        apply(create(&review, PanelKind::Review)).unwrap();
        apply(create(&other, PanelKind::Terminal)).unwrap();
        let set = |id: &PanelId, worktree: Option<&WorktreeId>, source: Option<&PanelId>| {
            Operation::SetReviewSource {
                id: id.clone(),
                worktree: worktree.cloned(),
                source: source.cloned(),
            }
        };
        // A panel of another kind has no source, and an unknown checkout none.
        assert!(apply(set(&other, None, Some(&first))).is_err());
        assert!(apply(set(&review, Some(&feature), Some(&second))).is_err());

        let panel = apply(set(&review, None, Some(&first))).unwrap().unwrap();
        assert_eq!(review_source(&panel, None), Some(first.clone()));
        assert_eq!(review_source(&panel, Some(&feature)), None);
        assert_eq!(panel.fields, review_fields(None, &first));
        assert!(validate_fields(&panel.fields).is_ok());
        let panel = apply(set(&review, None, None)).unwrap().unwrap();
        assert!(panel.fields.is_empty());
    }

    #[test]
    fn only_well_formed_sources_are_stored() {
        let fields = |value| BTreeMap::from([(SOURCES_FIELD.to_owned(), value)]);
        let feature = worktree("feature");
        let source = PanelId::new("agent").unwrap();
        let mut stored = review_fields(Some(&feature), &source);
        assert!(validate_fields(&stored).is_ok());
        assert!(validate_fields(&BTreeMap::new()).is_ok());
        for wrong in [
            serde_json::json!("agent"),
            serde_json::json!({"": 1}),
            serde_json::json!({"": ""}),
        ] {
            assert!(validate_fields(&fields(wrong)).is_err());
        }
        let other = BTreeMap::from([("other".to_owned(), serde_json::json!({}))]);
        assert!(validate_fields(&other).is_err());

        set_source(&mut stored, None, Some(&source));
        retain_sources(&mut stored, |_| false);
        assert_eq!(stored, review_fields(None, &source));
    }
}
