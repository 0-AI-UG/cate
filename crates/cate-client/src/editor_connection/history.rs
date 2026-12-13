use super::{
    EditorCommand, EditorConnection, EditorFailure, EditorIssue, EditorResult, EditorValue,
};
use cate_model::{TextBufferId, TextEdit};
use cate_protocol::{RpcErrorCode, file_rpc::text as wire};
use std::collections::VecDeque;

const MAX_BUFFERS: usize = 128;
const MAX_STEPS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorHistoryDirection {
    Undo,
    Redo,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct EditorHistoryState {
    pub can_undo: bool,
    pub can_redo: bool,
}

/// Changes that one undo takes back, in the order they were made.
type Step = Vec<[u8; 32]>;

#[derive(Default)]
struct History {
    undo: VecDeque<Step>,
    redo: VecDeque<Step>,
    /// The last typed edit, whose step the next one may continue.
    typing: Option<Typing>,
}

/// Where typing or deleting goes on when it belongs to the same step.
enum Typing {
    Inserted { end: u32, word_ended: bool },
    Deleted { at: u32 },
}

impl Typing {
    fn of(edit: &TextEdit) -> Option<Self> {
        if edit.insert.is_empty() {
            return (edit.delete_bytes > 0).then_some(Self::Deleted { at: edit.start });
        }
        (edit.delete_bytes == 0 && !edit.insert.contains('\n')).then(|| Self::Inserted {
            end: edit.start + edit.insert.len() as u32,
            word_ended: edit.insert.ends_with(char::is_whitespace),
        })
    }

    /// One step is a word with the space after it, or a run of deletions.
    fn continued_by(&self, edit: &TextEdit) -> bool {
        match self {
            Self::Inserted { end, word_ended } => {
                edit.delete_bytes == 0
                    && edit.start == *end
                    && !edit.insert.contains('\n')
                    && !(*word_ended && !edit.insert.starts_with(char::is_whitespace))
            }
            Self::Deleted { at } => {
                edit.insert.is_empty()
                    && (edit.start == *at || edit.start + edit.delete_bytes == *at)
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Histories(VecDeque<(TextBufferId, History)>);

impl Histories {
    fn get(&self, buffer: TextBufferId) -> Option<&History> {
        self.0
            .iter()
            .find_map(|(id, history)| (*id == buffer).then_some(history))
    }

    fn remove(&mut self, buffer: TextBufferId) -> Option<History> {
        let index = self.0.iter().position(|(id, _)| *id == buffer)?;
        self.0.remove(index).map(|(_, history)| history)
    }

    pub(super) fn record(
        &mut self,
        result: &EditorResult,
        direction: Option<EditorHistoryDirection>,
    ) {
        let Some(buffer) = result.command.buffer() else {
            return;
        };
        match (&result.command, &result.outcome) {
            (_, Err(EditorFailure::Remote(error))) if error.code == RpcErrorCode::Gone => {
                self.remove(buffer);
                return;
            }
            // Others changed this step since. The ones before it stay usable.
            (EditorCommand::Invert(_), Err(EditorFailure::Remote(error)))
                if error.message == wire::IRREVERSIBLE =>
            {
                if let Some((_, history)) = self.0.iter_mut().find(|(id, _)| *id == buffer) {
                    match direction {
                        Some(EditorHistoryDirection::Undo) => history.undo.pop_back(),
                        Some(EditorHistoryDirection::Redo) => history.redo.pop_back(),
                        None => None,
                    };
                }
                return;
            }
            (EditorCommand::Close(_), Ok(EditorValue::Closed))
            | (
                EditorCommand::Replace(_) | EditorCommand::Resolve(_) | EditorCommand::Close(_),
                Err(EditorFailure::Unknown),
            ) => {
                self.remove(buffer);
                return;
            }
            (EditorCommand::Resolve(request), Ok(EditorValue::Head(head)))
                if request.expected != head.version =>
            {
                self.remove(buffer);
                return;
            }
            _ => {}
        }
        let changes = result.confirmed_changes();
        if changes.is_empty() {
            return;
        }
        let mut history = self.remove(buffer).unwrap_or_default();
        let typing = history.typing.take();
        let target = match direction {
            Some(EditorHistoryDirection::Undo) => {
                history.undo.pop_back();
                &mut history.redo
            }
            Some(EditorHistoryDirection::Redo) => {
                history.redo.pop_back();
                &mut history.undo
            }
            None if matches!(result.command, EditorCommand::Invert(_)) => return,
            None => {
                history.redo.clear();
                &mut history.undo
            }
        };
        let edit = match &result.command {
            EditorCommand::Edit(request) => Some(&request.edit),
            _ => None,
        };
        if let Some(step) = target
            .back_mut()
            .filter(|step| step.len() + changes.len() <= wire::MAX_INVERTED_CHANGES)
            && typing
                .zip(edit)
                .is_some_and(|(typing, edit)| typing.continued_by(edit))
        {
            step.extend_from_slice(changes);
        } else {
            if target.len() == MAX_STEPS {
                target.pop_front();
            }
            target.push_back(changes.to_vec());
        }
        history.typing = edit.and_then(Typing::of);
        if self.0.len() == MAX_BUFFERS {
            self.0.pop_front();
        }
        self.0.push_back((buffer, history));
    }
}

impl EditorConnection {
    pub fn history(&self, buffer: TextBufferId) -> EditorHistoryState {
        self.history
            .get(buffer)
            .map_or_else(EditorHistoryState::default, |history| EditorHistoryState {
                can_undo: !history.undo.is_empty(),
                can_redo: !history.redo.is_empty(),
            })
    }

    pub fn submit_history(
        &mut self,
        observed: &wire::Head,
        direction: EditorHistoryDirection,
    ) -> Result<(), EditorIssue> {
        if self.active.is_some() || self.result.is_some() {
            return Err(EditorIssue::Busy);
        }
        if !observed.valid_for(observed.buffer) {
            return Err(EditorIssue::Invalid);
        }
        let history = self
            .history
            .get(observed.buffer)
            .ok_or(EditorIssue::NoHistory)?;
        let changes = match direction {
            EditorHistoryDirection::Undo => history.undo.back(),
            EditorHistoryDirection::Redo => history.redo.back(),
        }
        .cloned()
        .ok_or(EditorIssue::NoHistory)?;
        self.submit(EditorCommand::Invert(wire::Invert {
            buffer: observed.buffer,
            changes,
        }))?;
        self.history_direction = Some(direction);
        Ok(())
    }

    /// Start a new attachment scope. The host calls this after detaching the
    /// previous workspace or participant.
    pub fn clear_history(&mut self) {
        self.history.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{TextEdit, TextVersion};
    use cate_protocol::{Message, Reply, RpcError};

    fn head(buffer: u8, revision: u8) -> wire::Head {
        wire::Head {
            buffer: TextBufferId::new([buffer; 16]).unwrap(),
            version: TextVersion {
                heads: vec![[revision; 32]],
            },
            bytes: 1,
            baseline: wire::DiskVersion {
                bytes: 0,
                sha256: [0; 32],
            },
            disk_observation: wire::DiskObservation::Present,
            external: None,
            dirty: true,
            read_only: false,
            persistence_blocked: false,
            save_counter: 0,
            pending_save: None,
        }
    }

    fn sent(editor: &mut EditorConnection) -> u64 {
        let Some(Message::Request { id, .. }) = editor.take_request() else {
            panic!("missing editor request");
        };
        id
    }

    fn edited(after: &wire::Head) -> Reply {
        Reply::Ok(
            serde_json::to_value(wire::Edited {
                changes: after.version.heads.clone(),
                head: after.clone(),
            })
            .unwrap(),
        )
    }

    fn type_at(
        editor: &mut EditorConnection,
        before: &wire::Head,
        after: &wire::Head,
        (start, delete_bytes, insert): (u32, u32, &str),
    ) {
        editor
            .submit(EditorCommand::Edit(wire::Edit {
                buffer: before.buffer,
                edit: TextEdit {
                    expected: before.version.clone(),
                    start,
                    delete_bytes,
                    insert: insert.into(),
                },
            }))
            .unwrap();
        let id = sent(editor);
        let mut reply = wire::Edited {
            changes: after.version.heads.clone(),
            head: after.clone(),
        };
        if before == after {
            reply.changes.clear();
        }
        editor.receive(id, Reply::Ok(serde_json::to_value(reply).unwrap()));
        assert!(editor.take_result().unwrap().outcome.is_ok());
    }

    /// Separate steps: each edit inserts before the previous one.
    fn edit(editor: &mut EditorConnection, before: &wire::Head, after: &wire::Head) {
        type_at(editor, before, after, (0, 0, "x"));
    }

    /// Presses Undo and returns the changes it names.
    fn undo(
        editor: &mut EditorConnection,
        now: &wire::Head,
        reply: impl FnOnce(&wire::Invert) -> Reply,
    ) -> Vec<[u8; 32]> {
        editor
            .submit_history(now, EditorHistoryDirection::Undo)
            .unwrap();
        let Some((EditorCommand::Invert(request), _)) = &editor.active else {
            panic!("undo sends an inverse")
        };
        let request = request.clone();
        let id = sent(editor);
        editor.receive(id, reply(&request));
        editor.take_result().unwrap();
        request.changes
    }

    fn conflict(message: &str) -> Reply {
        Reply::Error(RpcError {
            code: RpcErrorCode::Conflict,
            message: message.into(),
        })
    }

    #[test]
    fn a_word_and_a_run_of_deletions_are_one_step_each() {
        let mut editor = EditorConnection::default();
        let typed = [
            (0, 0, "o"),
            (1, 0, "n"),
            (2, 0, " "),
            (3, 0, "t"),
            (4, 0, "\n"),
            (4, 1, ""),
            (3, 1, ""),
            (0, 0, "elsewhere"),
        ];
        for (at, edit) in typed.into_iter().enumerate() {
            let at = at as u8 + 1;
            type_at(&mut editor, &head(1, at), &head(1, at + 1), edit);
        }
        let mut now = 9;
        for step in [vec![9], vec![7, 8], vec![6], vec![5], vec![2, 3, 4]] {
            now += 1;
            let named = undo(&mut editor, &head(1, now), |_| edited(&head(1, now + 1)));
            assert_eq!(named, Vec::from_iter(step.into_iter().map(|id| [id; 32])));
        }
        assert!(!editor.history(head(1, 1).buffer).can_undo);
    }

    #[test]
    fn an_edit_merged_with_someone_elses_can_be_undone() {
        let mut editor = EditorConnection::default();
        editor
            .submit(EditorCommand::Edit(wire::Edit {
                buffer: head(1, 1).buffer,
                edit: TextEdit {
                    expected: head(1, 1).version,
                    start: 0,
                    delete_bytes: 0,
                    insert: "x".into(),
                },
            }))
            .unwrap();
        let id = sent(&mut editor);
        let mut merged = head(1, 2);
        merged.version.heads.push([7; 32]);
        editor.receive(
            id,
            Reply::Ok(
                serde_json::to_value(wire::Edited {
                    changes: vec![[2; 32]],
                    head: merged.clone(),
                })
                .unwrap(),
            ),
        );
        editor.take_result().unwrap();
        assert_eq!(
            undo(&mut editor, &merged, |_| edited(&head(1, 9))),
            [[2; 32]]
        );
    }

    #[test]
    fn a_step_that_others_changed_is_skipped_and_the_one_before_stays() {
        let mut editor = EditorConnection::default();
        edit(&mut editor, &head(1, 1), &head(1, 2));
        edit(&mut editor, &head(1, 2), &head(1, 3));
        let refused = undo(&mut editor, &head(1, 3), |_| conflict(wire::IRREVERSIBLE));
        assert_eq!(refused, [[3; 32]]);
        assert!(!editor.history(head(1, 3).buffer).can_redo);
        assert_eq!(
            undo(&mut editor, &head(1, 3), |_| edited(&head(1, 4))),
            [[2; 32]]
        );
    }

    #[test]
    fn editor_history_moves_only_confirmed_targets_and_new_edits_clear_redo() {
        let mut editor = EditorConnection::default();
        edit(&mut editor, &head(1, 1), &head(1, 2));
        edit(&mut editor, &head(1, 2), &head(1, 3));
        undo(&mut editor, &head(1, 3), |_| conflict(""));
        assert!(!editor.history(head(1, 3).buffer).can_redo);
        let named = undo(&mut editor, &head(1, 3), |_| edited(&head(1, 4)));
        assert_eq!(named, [[3; 32]]);
        assert!(editor.history(head(1, 4).buffer).can_redo);

        edit(&mut editor, &head(1, 4), &head(1, 4));
        assert!(editor.history(head(1, 4).buffer).can_redo);
        edit(&mut editor, &head(1, 4), &head(1, 5));
        assert_eq!(
            editor.submit_history(&head(1, 5), EditorHistoryDirection::Redo),
            Err(EditorIssue::NoHistory)
        );
    }

    #[test]
    fn a_lost_connection_keeps_the_steps() {
        let mut editor = EditorConnection::default();
        edit(&mut editor, &head(1, 1), &head(1, 2));
        editor
            .submit_history(&head(1, 2), EditorHistoryDirection::Undo)
            .unwrap();
        editor.connection_lost();
        assert!(matches!(
            editor.take_result().unwrap().outcome,
            Err(EditorFailure::NotSent)
        ));
        assert!(editor.history(head(1, 2).buffer).can_undo);
        editor
            .submit_history(&head(1, 2), EditorHistoryDirection::Undo)
            .unwrap();
        sent(&mut editor);
        editor.connection_lost();
        assert!(matches!(
            editor.take_result().unwrap().outcome,
            Err(EditorFailure::Unknown)
        ));
        // Whether it happened is open. If it did, the runtime refuses the next
        // one as irreversible and the step goes.
        assert!(editor.history(head(1, 2).buffer).can_undo);
        assert!(editor.take_request().is_none());
    }
}
