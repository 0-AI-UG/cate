use super::*;
use automerge::{ChangeHash, PatchAction, legacy::OpType};
use cate_model::TextInverse;
use std::collections::HashSet;

const MAX_INVERSE_SPLICES: usize = 8192;
const MAX_INVERSE_OPERATIONS: usize = 8192;

struct Splice {
    range: Range<usize>,
    restore: String,
}

impl TextReplica {
    pub fn invert(&mut self, request: &TextInverse) -> Result<TextVersion, E> {
        let current = self.snapshot()?;
        if current.version != request.expected {
            return Err(E::Stale);
        }
        let target = ChangeHash(request.change);
        let change = self
            .doc
            .get_change_by_hash(&target)
            .ok_or(E::UndoConflict)?;
        if change.actor_id() != self.doc.get_actor() || change.deps().is_empty() {
            return Err(E::UndoConflict);
        }
        if change.len() > MAX_INVERSE_OPERATIONS {
            return Err(E::Limit);
        }
        let at = [target];
        let message = format!("cate-text-inverse-v1:{target}");
        let later = self.doc.get_changes_meta(&at);
        if later.iter().any(|entry| {
            &*entry.actor == self.doc.get_actor()
                && entry.message.as_deref() == Some(message.as_str())
        }) {
            return Err(E::UndoConflict);
        }
        let historical = self
            .doc
            .text_at(&self.object, &at)
            .map_err(|_| E::InvalidReplica)?;
        let inverse = self.historical_inverse(&historical, &at, change.deps())?;
        if inverse.iter().any(|splice| !splice.restore.is_empty()) {
            let removed: HashSet<_> = change
                .decode()
                .operations
                .into_iter()
                .filter(|op| matches!(op.action, OpType::Delete))
                .flat_map(|op| op.pred)
                .collect();
            for entry in later {
                let other = self
                    .doc
                    .get_change_by_hash(&entry.hash)
                    .ok_or(E::InvalidReplica)?;
                if other.decode().operations.iter().any(|op| {
                    matches!(op.action, OpType::Delete)
                        && op.pred.iter().any(|id| removed.contains(id))
                }) {
                    return Err(E::UndoConflict);
                }
            }
        }

        // Undo and Redo go back step by step, so the text is usually the one
        // this change left. Its characters may be new ones by then: text that
        // comes back is inserted again. Offsets still find them.
        if current.text == historical && !inverse.is_empty() {
            let edits = inverse
                .iter()
                .map(|splice| (splice.range.clone(), splice.restore.as_str()));
            return self.apply_splices(&current.text, edits, Some(message));
        }

        let mut edits: Vec<(Range<usize>, &str)> = Vec::new();
        for splice in &inverse {
            let expected = &historical[splice.range.clone()];
            if splice.restore.is_empty() {
                // Delete only characters actually inserted by the selected
                // change and still visible. Peer text can sit between them.
                for (offset, ch) in expected.char_indices() {
                    let Some(start) =
                        self.live_position(splice.range.start + offset, &at, &current.text)?
                    else {
                        continue;
                    };
                    let end = start + ch.len_utf8();
                    if let Some((last, _)) = edits.last_mut()
                        && last.end == start
                    {
                        last.end = end;
                    } else {
                        edits.push((start..end, ""));
                    }
                    if edits.len() > MAX_INVERSE_SPLICES {
                        return Err(E::Limit);
                    }
                }
                continue;
            }

            let start = match historical[..splice.range.start].char_indices().next_back() {
                Some((left, ch)) => {
                    self.live_position(left, &at, &current.text)?
                        .ok_or(E::UndoConflict)?
                        + ch.len_utf8()
                }
                None => 0,
            };
            let end = if splice.range.end == historical.len() {
                current.text.len()
            } else {
                self.live_position(splice.range.end, &at, &current.text)?
                    .ok_or(E::UndoConflict)?
            };
            if current.text.get(start..end) != Some(expected) {
                return Err(E::UndoConflict);
            }
            for (offset, _) in expected.char_indices() {
                if self.live_position(splice.range.start + offset, &at, &current.text)?
                    != Some(start + offset)
                {
                    return Err(E::UndoConflict);
                }
            }
            edits.push((start..end, splice.restore.as_str()));
            if edits.len() > MAX_INVERSE_SPLICES {
                return Err(E::Limit);
            }
        }
        if edits.is_empty() || edits.windows(2).any(|pair| pair[0].0.end > pair[1].0.start) {
            return Err(E::UndoConflict);
        }
        self.apply_splices(&current.text, edits.into_iter(), Some(message))
    }

    fn live_position(
        &self,
        position: usize,
        at: &[ChangeHash],
        current: &str,
    ) -> Result<Option<usize>, E> {
        let cursor = self
            .doc
            .get_cursor(&self.object, position, Some(at))
            .map_err(|_| E::InvalidReplica)?;
        let position = self
            .doc
            .get_cursor_position(&self.object, &cursor, None)
            .map_err(|_| E::InvalidReplica)?;
        if position >= current.len()
            || self
                .doc
                .get_cursor(&self.object, position, None)
                .map_err(|_| E::InvalidReplica)?
                != cursor
        {
            return Ok(None);
        }
        Ok(Some(position))
    }

    fn historical_inverse(
        &self,
        historical: &str,
        target: &[ChangeHash],
        previous: &[ChangeHash],
    ) -> Result<Vec<Splice>, E> {
        let patches = self
            .doc
            .diff_obj(&self.object, target, previous, false)
            .map_err(|_| E::InvalidReplica)?;
        let mut splices: Vec<Splice> = Vec::new();
        let (mut source, mut output) = (0usize, 0usize);
        for patch in patches {
            let (index, length, restore) = match patch.action {
                PatchAction::SpliceText { index, value, .. } => (index, 0, value.make_string()),
                PatchAction::DeleteSeq { index, length } => (index, length, String::new()),
                _ => return Err(E::UndoConflict),
            };
            // Patch indices apply to the output so far. Convert to disjoint
            // ranges in the original post-change revision.
            source += index.checked_sub(output).ok_or(E::InvalidReplica)?;
            output = index + restore.len();
            if historical.get(source..source + length).is_none() {
                return Err(E::InvalidReplica);
            }
            if let Some(last) = splices.last_mut()
                && last.range.end == source
            {
                last.range.end += length;
                last.restore.push_str(&restore);
            } else {
                splices.push(Splice {
                    range: source..source + length,
                    restore,
                });
            }
            if splices.len() > MAX_INVERSE_SPLICES {
                return Err(E::Limit);
            }
            source += length;
        }
        Ok(splices)
    }
}
