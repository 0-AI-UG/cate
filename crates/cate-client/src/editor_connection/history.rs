use super::{
    EditorCommand, EditorConnection, EditorFailure, EditorIssue, EditorResult, EditorValue,
};
use cate_model::{TextBufferId, TextInverse};
use cate_protocol::{RpcErrorCode, file_rpc::text as wire};
use std::collections::VecDeque;

const MAX_BUFFERS: usize = 128;
const MAX_CHANGES: usize = 64;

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

#[derive(Default)]
struct History {
    undo: VecDeque<[u8; 32]>,
    redo: VecDeque<[u8; 32]>,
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
            (EditorCommand::Close(_), Ok(EditorValue::Closed))
            | (
                EditorCommand::Edit(_)
                | EditorCommand::Replace(_)
                | EditorCommand::Invert(_)
                | EditorCommand::Resolve(_)
                | EditorCommand::Close(_),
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
        let Some(change) = result.confirmed_change() else {
            return;
        };
        let mut history = self.remove(buffer).unwrap_or_default();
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
        if target.len() == MAX_CHANGES {
            target.pop_front();
        }
        target.push_back(change);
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
        let change = match direction {
            EditorHistoryDirection::Undo => history.undo.back(),
            EditorHistoryDirection::Redo => history.redo.back(),
        }
        .copied()
        .ok_or(EditorIssue::NoHistory)?;
        self.submit(EditorCommand::Invert(wire::Invert {
            buffer: observed.buffer,
            inverse: TextInverse {
                expected: observed.version.clone(),
                change,
            },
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

    fn edit(editor: &mut EditorConnection, before: &wire::Head, after: &wire::Head) {
        editor
            .submit(EditorCommand::Edit(wire::Edit {
                buffer: before.buffer,
                edit: TextEdit {
                    expected: before.version.clone(),
                    start: 0,
                    delete_bytes: 0,
                    insert: "x".into(),
                },
            }))
            .unwrap();
        let id = sent(editor);
        editor.receive(id, Reply::Ok(serde_json::to_value(after).unwrap()));
        assert!(editor.take_result().unwrap().outcome.is_ok());
    }

    #[test]
    fn editor_history_moves_only_confirmed_targets_and_new_edits_clear_redo() {
        let mut editor = EditorConnection::default();
        edit(&mut editor, &head(1, 1), &head(1, 2));
        edit(&mut editor, &head(1, 2), &head(1, 3));
        editor
            .submit_history(&head(1, 3), EditorHistoryDirection::Undo)
            .unwrap();
        let id = sent(&mut editor);
        editor.receive(
            id,
            Reply::Error(RpcError {
                code: RpcErrorCode::Conflict,
                message: String::new(),
            }),
        );
        assert!(editor.take_result().unwrap().outcome.is_err());
        assert!(!editor.history(head(1, 3).buffer).can_redo);
        editor
            .submit_history(&head(1, 3), EditorHistoryDirection::Undo)
            .unwrap();
        let id = sent(&mut editor);
        editor.receive(id, Reply::Ok(serde_json::to_value(head(1, 4)).unwrap()));
        let result = editor.take_result().unwrap();
        assert!(matches!(result.command, EditorCommand::Invert(p) if p.inverse.change == [3; 32]));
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
    fn editor_history_preserves_unsent_targets_and_drops_only_uncertain_buffer() {
        let mut editor = EditorConnection::default();
        edit(&mut editor, &head(1, 1), &head(1, 2));
        edit(&mut editor, &head(2, 1), &head(2, 2));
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
        assert_eq!(
            editor.history(head(1, 2).buffer),
            EditorHistoryState::default()
        );
        assert!(editor.history(head(2, 2).buffer).can_undo);
        assert!(editor.take_request().is_none());
    }
}
