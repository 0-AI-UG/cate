//! An edit whose reply never arrives: the runtime may have it or not.

use super::typing_after_save::Fixture;
use crate::native_ui::editor_session::EditorCommand;
use cate_client::{EditorFailure, EditorResult, FileConnection};
use cate_protocol::{RpcError, RpcErrorCode};

const TYPED: &str = "base one";
const LATER: &str = "base one two";

/// Types, loses the connection with the edit unanswered, types on and connects
/// again. `at_the_runtime` runs while the Editor is disconnected.
fn reconnect_after_losing_the_reply(
    arrived: bool,
    at_the_runtime: impl FnOnce(&mut Fixture),
) -> Fixture {
    let mut fixture = Fixture::new();
    fixture.type_text(1, TYPED);
    assert!(fixture.send());
    let Some(command @ EditorCommand::Edit(_)) = fixture.sent.take() else {
        panic!("typing sends an edit");
    };
    if arrived {
        fixture.change(TYPED.into());
    }
    at_the_runtime(&mut fixture);
    fixture.editor.reconcile_attachment(
        None,
        false,
        false,
        Some(EditorResult {
            command,
            outcome: Err(EditorFailure::Unknown),
        }),
    );
    fixture.publish();
    assert!(!fixture.editor.snapshot().conflict);
    fixture.type_text(2, LATER);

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
    fixture
}

#[test]
fn our_own_edit_is_recognized_after_its_reply_was_lost() {
    for arrived in [true, false] {
        let mut fixture = reconnect_after_losing_the_reply(arrived, |_| {});
        assert!(!fixture.editor.snapshot().conflict, "{arrived}");
        // The view still types against the text it was opened with.
        fixture.type_text(3, "base one two three");
        fixture.settle();
        assert_eq!(fixture.text, "base one two three", "{arrived}");
        fixture.shows("base one two three", true);
        let snapshot = fixture.editor.snapshot();
        assert!(!snapshot.conflict && !snapshot.unsent && snapshot.error.is_none());
        fixture.save(3, "base one two three");
        fixture.settle();
        fixture.shows("base one two three", false);
    }
}

#[test]
fn someone_elses_change_is_still_shown_after_a_lost_reply() {
    for (arrived, text) in [
        (true, "peer base one"),
        (false, "peer base"),
        (true, "base one!"),
    ] {
        let mut fixture =
            reconnect_after_losing_the_reply(arrived, |fixture| fixture.change(text.into()));
        fixture.settle();
        assert!(fixture.editor.snapshot().conflict, "{text}");
        assert_eq!(fixture.text, text);
        fixture.shows(LATER, true);
    }
}

#[test]
fn an_edit_that_arrives_after_all_is_recognized_when_the_next_one_is_refused() {
    let mut fixture = reconnect_after_losing_the_reply(false, |_| {});
    assert!(fixture.send());
    let command = fixture.sent.take().unwrap();
    assert!(matches!(command, EditorCommand::Edit(_)));
    fixture.change(TYPED.into());
    // The runtime takes one edit of a device from one version.
    fixture.reply(
        command,
        Err(EditorFailure::Remote(RpcError {
            code: RpcErrorCode::Conflict,
            message: "text observation changed".into(),
        })),
    );
    fixture.settle();
    assert_eq!(fixture.text, LATER);
    fixture.shows(LATER, true);
    let snapshot = fixture.editor.snapshot();
    assert!(!snapshot.conflict && !snapshot.unsent && snapshot.error.is_none());
}

#[test]
fn a_runtime_that_never_answers_edits_is_not_asked_forever() {
    let mut fixture = Fixture::new();
    fixture.type_text(1, TYPED);
    for attempt in 0.. {
        assert!(attempt < 10, "the Editor keeps sending the edit");
        if !fixture.send() {
            break;
        }
        match fixture.sent.take().unwrap() {
            command @ EditorCommand::Edit(_) => {
                fixture.reply(command, Err(EditorFailure::Unknown));
            }
            command => {
                fixture.sent = Some(command);
                fixture.answer();
            }
        }
    }
    let snapshot = fixture.editor.snapshot();
    assert!(snapshot.conflict && snapshot.error.is_some());
    assert_eq!(fixture.text, "base");
    fixture.shows(TYPED, true);
}
