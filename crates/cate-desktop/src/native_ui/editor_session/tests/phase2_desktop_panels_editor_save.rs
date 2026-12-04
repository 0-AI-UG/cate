use super::{EditorResult, EditorValue, capture, conflict, idle_client, visible_save};
use crate::native_ui::editor_session::{EditorCommand, EditorSession, FilePath, wire};
use cate_client::EditorCapture;

#[test]
fn ordinary_file_in_the_workspace_temporary_folder_saves_in_place() {
    let path = FilePath::Utf8(".cate/tmp/dropped.ts".into());
    let mut editor = EditorSession::new(path.clone(), None);
    assert!(matches!(
        editor.open_command(),
        EditorCommand::Open(request) if request.path == path
    ));

    let (fixture, _) = conflict();
    let mut head = fixture.head.unwrap();
    head.external = None;
    let buffer = head.buffer;
    let version = head.version.clone();
    let baseline = head.baseline;
    let text = "export const dropped = true;\n";
    editor.attachment = fixture.attachment;
    editor.ready = true;
    editor.open = false;
    capture(&mut editor, head, text);
    editor.publish_snapshot(&idle_client());
    assert_eq!(editor.snapshot().disk, Some(wire::DiskObservation::Present));
    assert!(editor.snapshot().save_source.is_some());

    editor.act(visible_save(&editor, 0, text));
    let Some(EditorCommand::PrepareSave(request)) = editor.take_save() else {
        panic!("the ordinary dropped file must prepare a save in place");
    };
    assert_eq!(request.buffer, buffer);
    assert_eq!(request.expected, version);
    assert_eq!(request.baseline, baseline);
    assert_eq!(request.destination, None);
    assert!(!request.recreate && !request.create_parents);
    assert!(editor.take_save_as().is_none());
}

#[test]
fn a_file_stays_loading_until_its_first_admitted_text_capture() {
    let path = FilePath::Utf8("first-snapshot.ts".into());
    let mut editor = EditorSession::new(path.clone(), None);
    let client = idle_client();
    let (fixture, _) = conflict();
    let mut head = fixture.head.unwrap();
    head.external = None;
    head.dirty = false;
    let attachment = fixture.attachment;
    let text = "export const captured = true;\n";
    head.bytes = text.len().try_into().unwrap();

    editor.reconcile_attachment(attachment, true, false, None);
    editor.publish_snapshot(&client);
    assert!(editor.snapshot().busy);
    assert!(editor.snapshot().text.is_none());
    let open = editor.open_command();
    assert!(matches!(&open, EditorCommand::Open(request) if request.path == path));

    editor.open = false;
    editor.in_flight = true;
    editor.reconcile_attachment(
        attachment,
        true,
        false,
        Some(EditorResult {
            command: open,
            outcome: Ok(EditorValue::Head(head.clone())),
        }),
    );
    let capture = editor.open_command();
    assert!(matches!(&capture, EditorCommand::Capture(request) if request.buffer == head.buffer));
    editor.in_flight = true;
    editor.publish_snapshot(&client);
    assert!(editor.snapshot().busy);
    assert!(editor.snapshot().text.is_none());

    editor.reconcile_attachment(
        attachment,
        true,
        false,
        Some(EditorResult {
            command: capture,
            outcome: Ok(EditorValue::Capture(EditorCapture {
                head,
                text: text.into(),
                external: None,
            })),
        }),
    );
    editor.publish_snapshot(&client);
    assert!(!editor.snapshot().busy);
    assert_eq!(editor.snapshot().text.as_deref(), Some(text));
    assert!(editor.snapshot().draft_basis.is_some());
}

#[test]
#[ignore = "gap: editor-view-save-conflict-feedback"]
fn editor_save_reports_storage_failure_without_reporting_a_conflict_as_failure() {
    use cate_client::EditorFailure;
    use cate_protocol::{RpcError, RpcErrorCode};

    let error_after_save = |code, message: &str| {
        let (mut editor, _) = conflict();
        editor.open = false;
        let mut head = editor.head.clone().unwrap();
        head.external = None;
        head.dirty = true;
        let text = "editor draft remains visible\n";
        capture(&mut editor, head, text);
        let client = idle_client();
        editor.publish_snapshot(&client);
        let revision = editor.snapshot().edited_through;
        editor.act(visible_save(&editor, revision, text));
        let command = editor.take_save().expect("prepare the current draft save");
        assert!(matches!(command, EditorCommand::PrepareSave(_)));
        editor.receive(EditorResult {
            command,
            outcome: Err(EditorFailure::Remote(RpcError {
                code,
                message: message.into(),
            })),
        });
        editor.publish_snapshot(&client);
        assert_eq!(editor.snapshot().text.as_deref(), Some(text));
        editor.snapshot().error.clone()
    };
    assert_eq!(
        error_after_save(RpcErrorCode::Internal, "fixture disk write failed").as_deref(),
        Some("fixture disk write failed")
    );
    assert_eq!(
        error_after_save(RpcErrorCode::Conflict, "fixture stale save observation"),
        None,
        "a stale save receipt should refresh the observed draft instead of showing an operation failure"
    );
}

#[test]
fn retrying_a_failed_save_preserves_the_shared_draft_and_its_revision() {
    use cate_client::EditorFailure;
    use cate_protocol::{RpcError, RpcErrorCode};

    let (mut editor, _) = conflict();
    editor.open = false;
    let mut head = editor.head.clone().unwrap();
    head.external = None;
    head.dirty = true;
    let text = "the unsaved shared text";
    let mut client = idle_client();
    capture(&mut editor, head.clone(), text);
    editor.publish_snapshot(&client);
    let revision = editor.snapshot().edited_through;
    editor.act(visible_save(&editor, revision, text));
    let Some(EditorCommand::PrepareSave(first)) = editor.take_save() else {
        panic!("initial save did not prepare the dirty draft");
    };
    editor.receive(EditorResult {
        command: EditorCommand::PrepareSave(first.clone()),
        outcome: Err(EditorFailure::Remote(RpcError {
            code: RpcErrorCode::Internal,
            message: "disk full".into(),
        })),
    });
    assert!(matches!(
        editor.next_action(&mut client),
        Some(EditorCommand::Capture(request)) if request.buffer == first.buffer
    ));
    capture(&mut editor, head, text);
    editor.publish_snapshot(&client);
    assert_eq!(editor.snapshot().error.as_deref(), Some("disk full"));
    assert_eq!(editor.snapshot().text.as_deref(), Some(text));
    assert!(editor.snapshot().dirty);
    assert!(editor.take_save().is_none());

    editor.act(visible_save(&editor, revision, text));
    let Some(EditorCommand::PrepareSave(retried)) = editor.take_save() else {
        panic!("explicit retry did not prepare the retained draft");
    };
    assert_eq!(retried.buffer, first.buffer);
    assert_eq!(retried.operation, first.operation);
    assert_eq!(retried.expected, first.expected);
    assert_eq!(retried.baseline, first.baseline);
    assert!(retried.destination.is_none());
}

#[test]
fn recovered_draft_copy_uses_the_retained_buffer_and_an_explicit_destination() {
    use crate::native_ui::editor::EditorAction;

    let (fixture, _) = conflict();
    let mut head = fixture.head.unwrap();
    head.disk_observation = wire::DiskObservation::Missing;
    head.external = None;
    let original = FilePath::Utf8("linked/.other-runtime/draft.txt".into());
    let mut editor = EditorSession::recovered(original.clone(), head.buffer);
    editor.attachment = fixture.attachment;
    editor.ready = true;
    editor.open = false;
    let text = "Recovered notes\n";
    capture(&mut editor, head.clone(), text);
    editor.publish_snapshot(&idle_client());
    assert!(editor.snapshot().dirty);
    assert_eq!(editor.snapshot().text.as_deref(), Some(text));
    editor.act(visible_save(&editor, 0, text));
    assert!(editor.take_save().is_none());

    let source = editor.snapshot().copy_source.clone().unwrap();
    let destination = FilePath::Utf8("linked/recovered-notes.txt".into());
    editor.act(EditorAction::SaveAs {
        destination: destination.clone(),
        source,
        create_parents: false,
    });
    let Some(EditorCommand::PrepareSave(request)) = editor.take_save_as() else {
        panic!("the accepted Save As target must prepare a new file");
    };
    assert_eq!(editor.path, original);
    assert_eq!(request.buffer, head.buffer);
    assert_eq!(request.expected, head.version);
    assert_eq!(request.destination, Some(destination));
    assert!(request.recreate);
    assert!(!request.create_parents);
    assert!(request.overwrite.is_none());
}

#[test]
fn an_unacknowledged_editor_draft_blocks_leaving_without_replacing_the_view() {
    use super::draft;

    let (mut editor, _) = conflict();
    let mut head = editor.head.clone().unwrap();
    head.external = None;
    editor.open = false;
    let text = "Retained local notes\n";
    let client = idle_client();
    capture(&mut editor, head, "baseline\n");
    editor.publish_snapshot(&client);
    let path = editor.path.clone();
    let attachment = editor.attachment;
    let buffer = editor.buffer;
    draft(&mut editor, 1, text);
    editor.publish_snapshot(&client);

    assert!(!editor.can_leave());
    assert_eq!(editor.path, path);
    assert_eq!(editor.attachment, attachment);
    assert_eq!(editor.buffer, buffer);
    assert_eq!(editor.snapshot().text.as_deref(), Some(text));
    assert_eq!(
        editor.snapshot().error.as_deref(),
        Some("Wait for the editor to confirm this change, or resolve the draft before leaving.")
    );
}
