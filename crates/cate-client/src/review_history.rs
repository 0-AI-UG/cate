//! The recorded edits a Review reads, and which of them it shows.

use crate::ReviewDiffRow;
use cate_model::PanelId;
use cate_protocol::agent_rpc::{EditChanges, EditHistoryCursor, EditSection, RecordedEdit};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// The history read so far, which each read continues.
#[derive(Debug, Default)]
pub struct ReviewHistory {
    known: BTreeMap<u64, Arc<RecordedEdit>>,
    cursor: Option<EditHistoryCursor>,
}

impl ReviewHistory {
    pub fn cursor(&self) -> Option<&EditHistoryCursor> {
        self.cursor.as_ref()
    }

    pub fn len(&self) -> usize {
        self.known.len()
    }

    pub fn is_empty(&self) -> bool {
        self.known.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Takes one read's changes; true when a record changed.
    pub fn apply(&mut self, changes: EditChanges) -> bool {
        let changed = !changes.records.is_empty() || !changes.removed.is_empty();
        for id in &changes.removed {
            self.known.remove(id);
        }
        for record in changes.records {
            self.known.insert(record.id, Arc::new(record));
        }
        self.cursor = Some(changes.cursor);
        changed
    }

    /// Newest first.
    pub fn records(&self) -> impl Iterator<Item = &Arc<RecordedEdit>> {
        self.known.values().rev()
    }
}

/// Whether a Review of the terminal `source`, or of the area holding `among`,
/// shows `record`.
pub fn reviews(
    record: &RecordedEdit,
    source: Option<&PanelId>,
    among: Option<&BTreeSet<PanelId>>,
) -> bool {
    let panel = &record.source.panel;
    source.is_none_or(|source| panel == source) && among.is_none_or(|among| among.contains(panel))
}

/// The rows of a diff page in hunks, each with its header. A fragment has no
/// place: it is one hunk without one, and its lines get number zero.
pub fn review_hunks<'a>(
    rows: Vec<ReviewDiffRow<'a>>,
    sections: &[EditSection],
) -> Vec<(Option<String>, Vec<ReviewDiffRow<'a>>)> {
    let mut hunks: Vec<(Option<&EditSection>, Vec<ReviewDiffRow<'a>>)> = Vec::new();
    let (mut old, mut new) = (0, 0);
    let mut sections = sections.iter().peekable();
    for mut row in rows {
        // `old` and `new` count the lines above this row.
        let section = sections.next_if(|next| (next.old, next.new) == (old, new));
        if section.is_some() || hunks.is_empty() {
            hunks.push((section, Vec::new()));
        }
        let (section, rows) = hunks.last_mut().expect("a hunk was pushed");
        if let Some(line) = &mut row.old {
            line.number = section.map_or(0, |section| {
                (section.old_start + old - section.old) as usize
            });
            old += 1;
        }
        if let Some(line) = &mut row.new {
            line.number = section.map_or(0, |section| {
                (section.new_start + new - section.new) as usize
            });
            new += 1;
        }
        rows.push(row);
    }
    hunks
        .into_iter()
        .map(|(section, rows)| {
            let header = section.map(|section| {
                let old = rows.iter().filter(|row| row.old.is_some()).count();
                let new = rows.iter().filter(|row| row.new.is_some()).count();
                format!(
                    "@@ -{},{old} +{},{new} @@",
                    section.old_start, section.new_start
                )
            });
            (header, rows)
        })
        .collect()
}
