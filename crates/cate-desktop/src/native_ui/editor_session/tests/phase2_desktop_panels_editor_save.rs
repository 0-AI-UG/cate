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
