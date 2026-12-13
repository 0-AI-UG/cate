//! Typing on before a Save has gone out. The fixture runtime answers one
//! request at a time, so each test chooses when the typing happens.

use super::{EditorResult, capture, conflict, idle_client};
use crate::native_ui::{
    editor::{EditorAction, EditorDraftInput, EditorSnapshot, ObservedSave, OverwriteConfirmation},
    editor_session::{EditorCommand, EditorRequest, EditorSession, wire},
};
use cate_client::{EditorCapture, EditorFailure, EditorValue, EditorWatchUpdate, FileConnection};
use cate_desktop::FilesView;
use cate_protocol::{RpcError, RpcErrorCode, file_rpc::FilePath};
use std::sync::Arc;

const SHOWN: &str = "base one";
const LATER: &str = "base one two";

pub(super) struct Fixture {
    pub(super) editor: EditorSession,
    /// What the runtime's buffer holds.
    pub(super) head: wire::Head,
    pub(super) text: String,
    /// What the runtime wrote to the file, oldest first.
    written: Vec<String>,
    /// What the runtime wrote to the file named in Save As.
    copies: Vec<String>,
    prepared: Option<wire::PrepareSave>,
    changes: u8,
    pub(super) sent: Option<EditorCommand>,
    /// What the view shows: the state after the worker's last round.
    view: Arc<EditorSnapshot>,
    /// The view's last Save, which each of its drafts carries.
    pressed: Option<Arc<ObservedSave>>,
}

fn disk(text: &str) -> wire::DiskVersion {
    let mut sha256 = [0; 32];
    sha256[..text.len()].copy_from_slice(text.as_bytes());
    wire::DiskVersion {
        bytes: text.len() as u32,
        sha256,
    }
}

impl Fixture {
    pub(super) fn new() -> Self {
        let (mut editor, _) = conflict();
        let mut head = editor.head.clone().unwrap();
        head.external = None;
        head.dirty = false;
        head.baseline = disk("base");
        editor.open = false;
        capture(&mut editor, head.clone(), "base");
        editor.publish_snapshot(&idle_client(), FilesView::new(1));
        Self {
            view: Arc::clone(editor.snapshot()),
            editor,
            head,
            text: "base".into(),
            written: Vec::new(),
            copies: Vec::new(),
            prepared: None,
            changes: 10,
            sent: None,
            pressed: None,
        }
    }

    pub(super) fn publish(&mut self) {
        self.editor
            .publish_snapshot(&idle_client(), FilesView::new(1));
        self.view = Arc::clone(self.editor.snapshot());
    }

    pub(super) fn type_text(&mut self, revision: u64, text: &str) {
        self.editor.act(EditorAction::Draft(EditorDraftInput {
            revision,
            basis: self.editor.snapshot.draft_basis.clone().unwrap(),
            text: Some(text.into()),
            save: self.pressed.clone(),
        }));
        self.editor
            .publish_snapshot(&idle_client(), FilesView::new(1));
        assert_eq!(
            self.editor.snapshot().text.as_deref(),
            Some(text),
            "the Editor shows typed text at once"
        );
    }

    /// Command-S in the view. The worker may hear of it only later.
    fn press(&mut self, revision: u64, text: &str) -> EditorAction {
        let save = self
            .view
            .observe_save(revision, text.into())
            .expect("the view can ask for a save");
        self.pressed = Some(Arc::clone(&save));
        EditorAction::Save(save)
    }

    /// Someone deletes the file, and the view says so.
    fn delete_file(&mut self) {
        self.head.disk_observation = wire::DiskObservation::Missing;
        self.watch();
        self.settle();
    }

    /// Save to restore in the view.
    fn press_restore(&mut self, revision: u64, text: &str) -> EditorAction {
        let save = self
            .view
            .observe_restore(revision, text.into())
            .expect("the view offers to restore the file");
        self.pressed = Some(Arc::clone(&save));
        EditorAction::Save(save)
    }

    pub(super) fn save(&mut self, revision: u64, text: &str) {
        let action = self.press(revision, text);
        self.editor.act(action);
    }

    /// Sends the next request, as `EditorSession::drive` orders them.
    pub(super) fn send(&mut self) -> bool {
        if self.sent.is_some() {
            return true;
        }
        let editor = &mut self.editor;
        self.sent = match editor.take_retry(editor.attachment) {
            Some(EditorRequest::Command(command)) => Some(command),
            Some(_) => panic!("unexpected retry"),
            None => editor
                .prepared
                .take()
                .map(EditorCommand::Save)
                .or_else(|| editor.next_action(&mut idle_client(), FilesView::new(1))),
        };
        self.editor.in_flight = self.sent.is_some();
        self.editor.edit_in_flight = matches!(self.sent, Some(EditorCommand::Edit(_)));
        self.publish();
        self.sent.is_some()
    }

    pub(super) fn change(&mut self, text: String) {
        self.changes += 1;
        self.head.version.heads = vec![[self.changes; 32]];
        self.head.bytes = text.len() as u32;
        self.head.dirty = true;
        self.text = text;
    }

    /// Carries out the sent request on the runtime.
    pub(super) fn answer(&mut self) {
        let command = self.sent.take().expect("a request is on its way");
        let stale = || {
            Err(EditorFailure::Remote(RpcError {
                code: RpcErrorCode::Conflict,
                message: "text buffer changed".into(),
            }))
        };
        let outcome = match &command {
            EditorCommand::Edit(request) => {
                let edit = &request.edit;
                let start = edit.start as usize;
                let merged = edit.expected != self.head.version;
                let before = self.head.version.heads[0];
                let mut text = self.text.clone();
                text.replace_range(start..start + edit.delete_bytes as usize, &edit.insert);
                self.change(text);
                if merged {
                    self.head.version.heads.insert(0, before);
                }
                Ok(EditorValue::Head(self.head.clone()))
            }
            EditorCommand::PrepareSave(request)
                if request.expected == self.head.version
                    && request.baseline == self.head.baseline
                    && self.head.external.is_none()
                    && (request.destination.is_some()
                        || request.recreate
                            == (self.head.disk_observation == wire::DiskObservation::Missing)) =>
            {
                self.prepared = Some(request.clone());
                Ok(EditorValue::Prepared(
                    self.info(request.operation, wire::SaveStatus::Pending),
                ))
            }
            EditorCommand::PrepareSave(_) => stale(),
            EditorCommand::Save(request) => {
                let info = self.info(request.operation, wire::SaveStatus::Saved);
                self.head.save_counter = request.operation;
                if info.destination.is_some() {
                    self.copies.push(self.text.clone());
                } else {
                    self.written.push(self.text.clone());
                    self.head.baseline = info.target;
                    self.head.dirty = false;
                    self.head.disk_observation = wire::DiskObservation::Present;
                }
                Ok(EditorValue::Saved(wire::Saved {
                    info,
                    head: self.head.clone(),
                }))
            }
            EditorCommand::Capture(_) => Ok(EditorValue::Capture(EditorCapture {
                head: self.head.clone(),
                text: self.text.clone(),
                external: None,
            })),
            _ => panic!("unexpected request"),
        };
        self.reply(command, outcome);
    }

    fn info(&self, operation: u64, status: wire::SaveStatus) -> wire::SaveInfo {
        wire::SaveInfo {
            recreate: self.prepared.as_ref().is_some_and(|save| save.recreate),
            create_parents: false,
            destination: self
                .prepared
                .as_ref()
                .and_then(|save| save.destination.clone()),
            overwrite: self.prepared.as_ref().and_then(|save| save.overwrite),
            operation,
            version: self.head.version.clone(),
            baseline: self.head.baseline,
            target: disk(&self.text),
            status,
        }
    }

    pub(super) fn reply(
        &mut self,
        command: EditorCommand,
        outcome: Result<EditorValue, EditorFailure>,
    ) {
        self.sent = None;
        let attachment = self.editor.attachment;
        self.editor.reconcile_attachment(
            attachment,
            true,
            false,
            Some(EditorResult { command, outcome }),
        );
        self.publish();
    }

    /// The runtime reports its buffer to the Editor.
    fn watch(&mut self) {
        self.editor
            .observe_watch(EditorWatchUpdate::Head(Box::new(self.head.clone())));
    }

    pub(super) fn settle(&mut self) {
        for _ in 0..30 {
            if !self.send() {
                assert_eq!(
                    self.editor.undelivered().is_some(),
                    self.editor.competing_draft,
                    "typed text is held back although nothing is on its way"
                );
                return;
            }
            self.answer();
        }
        panic!("the Editor never comes to rest");
    }

    pub(super) fn shows(&self, text: &str, unsaved: bool) {
        let snapshot = self.editor.snapshot();
        assert_eq!(snapshot.text.as_deref(), Some(text));
        assert_eq!(snapshot.dirty, unsaved);
    }
}

/// Runs `at` once at every point of a save: before anything was sent, and
/// with each of its requests on its way.
fn at_each_point_of_a_save(at: impl Fn(&mut Fixture, &str)) {
    at_each_point(
        &["edit", "preparation", "write"],
        |fixture| {
            fixture.type_text(1, SHOWN);
            fixture.save(1, SHOWN);
        },
        at,
    );
}

fn at_each_point(requests: &[&str], start: impl Fn(&mut Fixture), at: impl Fn(&mut Fixture, &str)) {
    for point in 0..=requests.len() {
        let mut fixture = Fixture::new();
        start(&mut fixture);
        let mut name = "before the first request".to_owned();
        for (step, request) in requests[..point].iter().enumerate() {
            assert!(fixture.send());
            let sent = match fixture.sent.as_ref().unwrap() {
                EditorCommand::Edit(_) => "edit",
                EditorCommand::PrepareSave(_) => "preparation",
                EditorCommand::Save(_) => "write",
                _ => "another request",
            };
            assert_eq!(sent, *request);
            name = format!("during the {sent}");
            if step + 1 < point {
                fixture.answer();
            }
        }
        at(&mut fixture, &name);
    }
}

#[test]
fn typing_after_save_stays_out_of_the_file_and_stays_unsaved() {
    at_each_point_of_a_save(|fixture, point| {
        fixture.type_text(2, LATER);
        fixture.settle();
        assert_eq!(fixture.written, [SHOWN], "{point}");
        assert_eq!(fixture.text, LATER, "{point}");
        fixture.shows(LATER, true);
        assert!(fixture.editor.snapshot().error.is_none(), "{point}");
    });

    // The runtime can report the edit to its own author before it replies.
    let mut fixture = Fixture::new();
    fixture.type_text(1, SHOWN);
    fixture.send();
    fixture.save(1, SHOWN);
    fixture.type_text(2, LATER);
    fixture.answer();
    fixture.editor.capture = true;
    fixture.settle();
    assert_eq!(fixture.written, [SHOWN]);
    fixture.shows(LATER, true);
}

#[test]
fn typing_that_returns_to_the_saved_text_is_saved() {
    let mut fixture = Fixture::new();
    fixture.type_text(1, SHOWN);
    fixture.save(1, SHOWN);
    fixture.type_text(2, LATER);
    fixture.type_text(3, SHOWN);
    fixture.settle();
    assert_eq!(fixture.written, [SHOWN]);
    fixture.shows(SHOWN, false);

    // The same, with the later text confirmed and Save used at the end.
    let mut fixture = Fixture::new();
    fixture.type_text(1, SHOWN);
    fixture.send();
    let save = fixture.press(3, SHOWN);
    fixture.answer();
    fixture.type_text(3, SHOWN);
    fixture.editor.act(save);
    fixture.settle();
    assert_eq!(fixture.written, [SHOWN]);
    fixture.shows(SHOWN, false);
}

/// Drafts replace each other on their way to the worker, so the text of the
/// Save can arrive only with the Save, after the draft typed behind it.
#[test]
fn a_draft_that_overtakes_the_save_does_not_change_what_is_saved() {
    let mut fixture = Fixture::new();
    let first = fixture.press(1, SHOWN);
    fixture.type_text(2, LATER);
    assert!(fixture.send());
    fixture.editor.act(first);
    fixture.settle();
    assert_eq!(fixture.written, [SHOWN]);
    fixture.shows(LATER, true);

    // The first Save is heard of only after the second one has been done.
    let mut fixture = Fixture::new();
    let first = fixture.press(1, SHOWN);
    fixture.type_text(2, LATER);
    let second = fixture.press(2, LATER);
    fixture.type_text(3, "base one two three");
    fixture.settle();
    fixture.editor.act(first);
    fixture.editor.act(second);
    fixture.settle();
    assert_eq!(fixture.written, [LATER]);
    fixture.shows("base one two three", true);
    assert!(fixture.editor.snapshot().error.is_none());
}

#[test]
fn the_second_of_two_quick_saves_decides_the_file() {
    for type_again in [false, true] {
        at_each_point_of_a_save(|fixture, point| {
            fixture.type_text(2, LATER);
            fixture.save(2, LATER);
            if type_again {
                fixture.type_text(3, "base one two three");
            }
            fixture.settle();
            assert_eq!(fixture.written.last().unwrap(), LATER, "{point}");
            assert!(
                fixture
                    .written
                    .iter()
                    .all(|text| [SHOWN, LATER].contains(&text.as_str()))
            );
            if type_again {
                fixture.shows("base one two three", true);
            } else {
                fixture.shows(LATER, false);
            }
            assert!(fixture.editor.snapshot().error.is_none(), "{point}");
        });
    }
}

#[test]
fn someone_elses_edit_still_blocks_a_save_with_later_typing() {
    for reported in [false, true] {
        at_each_point_of_a_save(|fixture, point| {
            // Once prepared, the runtime takes no edit until the save ends.
            if point == "during the write" {
                return;
            }
            fixture.type_text(2, LATER);
            fixture.change(format!("{}, peer", fixture.text));
            if reported {
                fixture.watch();
            }
            fixture.settle();
            assert!(fixture.written.is_empty(), "{point}, {reported}");
            assert!(fixture.text.ends_with(", peer"));
            assert!(fixture.editor.snapshot().conflict, "{point}, {reported}");
            assert!(fixture.editor.snapshot().error.is_some());
            fixture.shows(LATER, true);
        });
    }
}

/// The view adopted someone else's text after its Save, and the worker hears
/// of both only with the next draft.
#[test]
fn a_save_never_takes_back_text_that_arrived_after_it() {
    let mut fixture = Fixture::new();
    fixture.press(1, SHOWN);
    fixture.change("base, peer".into());
    fixture.watch();
    fixture.settle();
    fixture.type_text(2, "base, peer two");
    fixture.settle();
    assert!(fixture.written.is_empty());
    assert_eq!(fixture.text, "base, peer two");
    fixture.shows("base, peer two", true);
    assert!(fixture.editor.snapshot().error.is_some());
}

#[test]
fn a_change_on_disk_still_blocks_a_save_with_later_typing() {
    at_each_point_of_a_save(|fixture, point| {
        if point == "during the write" {
            return;
        }
        fixture.type_text(2, LATER);
        fixture.head.external = Some(disk("theirs"));
        fixture.watch();
        fixture.settle();
        assert!(fixture.written.is_empty(), "{point}");
        assert!(fixture.editor.snapshot().conflict, "{point}");
        assert_eq!(fixture.text, LATER, "{point}");
        fixture.shows(LATER, true);
    });
}

#[test]
fn later_typing_survives_a_save_that_fails_or_gets_no_answer() {
    for failure in [
        || EditorFailure::Unknown,
        || {
            EditorFailure::Remote(RpcError {
                code: RpcErrorCode::Internal,
                message: "disk full".into(),
            })
        },
    ] {
        at_each_point_of_a_save(|fixture, point| {
            fixture.type_text(2, LATER);
            let edit = matches!(fixture.sent, Some(EditorCommand::Edit(_)));
            if let Some(command) = fixture.sent.take() {
                fixture.reply(command, Err(failure()));
                assert!(fixture.editor.snapshot().error.is_some(), "{point}");
                fixture.settle();
                assert!(fixture.written.is_empty(), "{point}");
                // A refused edit asks what to do with the draft.
                let refused = edit && failure() != EditorFailure::Unknown;
                assert_eq!(fixture.text == LATER, !refused, "{point}");
                assert!(fixture.editor.snapshot().error.is_some(), "{point}");
            }
            fixture.shows(LATER, true);
        });
    }
}

#[test]
fn later_typing_survives_a_lost_connection_and_the_save_is_not_repeated() {
    at_each_point_of_a_save(|fixture, point| {
        fixture.type_text(2, LATER);
        let result = fixture.sent.take().map(|command| EditorResult {
            command,
            outcome: Err(EditorFailure::Unknown),
        });
        fixture
            .editor
            .reconcile_attachment(None, false, false, result);
        fixture.publish();
        fixture.shows(LATER, true);
        assert!(fixture.editor.snapshot().error.is_some(), "{point}");

        let mut files = FileConnection::default();
        files.attach().unwrap();
        let attachment = files.attach().unwrap();
        fixture
            .editor
            .reconcile_attachment(Some(attachment), true, true, None);
        fixture.editor.open = false;
        fixture.sent = Some(fixture.editor.open_command());
        fixture.editor.in_flight = true;
        fixture.answer();
        fixture.type_text(3, "base one two three");
        fixture.settle();
        assert!(fixture.written.is_empty(), "{point}");
        assert_eq!(fixture.text, "base one two three", "{point}");
        assert!(!fixture.editor.snapshot().conflict, "{point}");
        fixture.shows("base one two three", true);
    });
}

#[test]
fn typing_after_save_to_restore_stays_out_of_the_file_and_stays_unsaved() {
    let confirmed = |fixture: &mut Fixture| {
        fixture.type_text(1, SHOWN);
        fixture.settle();
        fixture.delete_file();
        let restore = fixture.press_restore(1, SHOWN);
        fixture.editor.act(restore);
    };
    // Restored at once, before the runtime has the typed text.
    let unconfirmed = |fixture: &mut Fixture| {
        fixture.delete_file();
        fixture.type_text(1, SHOWN);
        let restore = fixture.press_restore(1, SHOWN);
        fixture.editor.act(restore);
    };
    let later = |fixture: &mut Fixture, point: &str| {
        fixture.type_text(2, LATER);
        fixture.settle();
        assert_eq!(fixture.written, [SHOWN], "{point}");
        assert_eq!(fixture.text, LATER, "{point}");
        fixture.shows(LATER, true);
        let snapshot = fixture.editor.snapshot();
        assert!(snapshot.error.is_none(), "{point}");
        assert!(snapshot.restore_source.is_none(), "{point}");
    };
    at_each_point(&["preparation", "write"], confirmed, later);
    at_each_point(&["edit", "preparation", "write"], unconfirmed, later);

    // The draft typed behind it reaches the worker first.
    let mut fixture = Fixture::new();
    fixture.delete_file();
    let restore = fixture.press_restore(0, "base");
    fixture.type_text(1, LATER);
    fixture.send();
    fixture.editor.act(restore);
    fixture.settle();
    assert_eq!(fixture.written, ["base"]);
    fixture.shows(LATER, true);
}

#[test]
fn save_to_restore_never_replaces_a_file_that_came_back() {
    let start = |fixture: &mut Fixture| {
        fixture.type_text(1, SHOWN);
        fixture.settle();
        fixture.delete_file();
        let restore = fixture.press_restore(1, SHOWN);
        fixture.editor.act(restore);
    };
    at_each_point(&["preparation"], start, |fixture, point| {
        fixture.type_text(2, LATER);
        fixture.head.disk_observation = wire::DiskObservation::Present;
        fixture.head.external = Some(disk("theirs"));
        fixture.watch();
        fixture.settle();
        assert!(fixture.written.is_empty(), "{point}");
        assert!(fixture.editor.snapshot().conflict, "{point}");
        fixture.shows(LATER, true);
    });
}

#[test]
fn typing_after_save_as_stays_out_of_the_copy_and_stays_unsaved() {
    for overwrite in [None, Some(disk("there"))] {
        let start = |fixture: &mut Fixture| {
            fixture.type_text(1, SHOWN);
            fixture.settle();
            let source = fixture.view.copy_source.clone().unwrap();
            let destination = FilePath::Utf8("copy.txt".into());
            let Some(preimage) = overwrite else {
                fixture.editor.act(EditorAction::SaveAs {
                    destination,
                    source,
                    create_parents: true,
                });
                return;
            };
            let confirmation = OverwriteConfirmation {
                read: {
                    let mut files = FileConnection::default();
                    files.attach().unwrap();
                    files.read_owned(destination.clone(), 64).unwrap()
                },
                destination,
                source,
                preimage,
            };
            fixture.editor.overwrite = Some(confirmation.clone());
            fixture
                .editor
                .act(EditorAction::ConfirmOverwrite(confirmation));
        };
        at_each_point(&["preparation", "write"], start, |fixture, point| {
            fixture.type_text(2, LATER);
            fixture.settle();
            assert_eq!(fixture.copies, [SHOWN], "{point}");
            assert!(fixture.written.is_empty(), "{point}");
            assert_eq!(fixture.text, LATER, "{point}");
            fixture.shows(LATER, true);
            let snapshot = fixture.editor.snapshot();
            assert!(snapshot.error.is_none(), "{point}");
            assert!(snapshot.saved_as.is_some(), "{point}");
        });
    }
}

#[test]
fn someone_elses_edit_still_stops_a_save_as() {
    let mut fixture = Fixture::new();
    fixture.editor.act(EditorAction::SaveAs {
        destination: FilePath::Utf8("copy.txt".into()),
        source: fixture.view.copy_source.clone().unwrap(),
        create_parents: true,
    });
    fixture.change("base, peer".into());
    fixture.watch();
    fixture.settle();
    assert!(fixture.copies.is_empty());
    assert!(fixture.editor.snapshot().error.is_some());
}

#[test]
fn typing_too_much_after_save_says_that_the_save_did_not_happen() {
    let mut fixture = Fixture::new();
    fixture.type_text(1, SHOWN);
    fixture.save(1, SHOWN);
    fixture.editor.act(EditorAction::Draft(EditorDraftInput {
        revision: 2,
        basis: fixture.editor.snapshot.draft_basis.clone().unwrap(),
        text: None,
        save: fixture.pressed.clone(),
    }));
    assert!(fixture.editor.snapshot().error.is_some());
}
