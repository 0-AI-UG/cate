use super::{capture, conflict, idle_client, visible_save};
use crate::native_ui::editor_session::{EditorCommand, EditorSession, FilePath, wire};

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
