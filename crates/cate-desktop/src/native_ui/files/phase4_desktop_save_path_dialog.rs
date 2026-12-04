use super::{EditorAction, FilesAction, Workspace, editor_snapshot, path};
use std::fs;

// SavePathDialog.test.tsx:158. Drive the overwrite review through the Files session.
#[tokio::test]
async fn cancelled_replace_can_be_reviewed_again_and_confirmed_for_the_same_file() {
    let workspace =
        Workspace::start(&[("notes.md", b"new notes\n"), ("readme.md", b"old readme\n")]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::OpenFile(path("notes.md")),
        &mut generation,
    );
    let opened = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some("new notes\n") && view.save_source.is_some() && !view.busy
    })
    .await;
    let source = opened.save_source.clone().unwrap();
    let destination = path("readme.md");
    let root = workspace.paths.workspace();

    files.editor_action(
        &mut client,
        generation,
        EditorAction::ReviewOverwrite {
            destination: destination.clone(),
            source: source.clone(),
        },
        &mut generation,
    );
    let reviewed = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.overwrite.is_some() || view.error.is_some()
    })
    .await;
    assert_eq!(reviewed.error, None);
    let first_review = reviewed.overwrite.as_ref().unwrap();
    assert_eq!(first_review.destination, destination);
    assert_eq!(fs::read(root.join("readme.md")).unwrap(), b"old readme\n");

    files.editor_action(
        &mut client,
        generation,
        EditorAction::CancelOverwrite,
        &mut generation,
    );
    let cancelled = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.overwrite.is_none() && !view.checking_destination && !view.busy
    })
    .await;
    assert_eq!(cancelled.error, None);
    assert!(cancelled.saved_as.is_none());
    assert_eq!(fs::read(root.join("readme.md")).unwrap(), b"old readme\n");

    files.editor_action(
        &mut client,
        generation,
        EditorAction::ReviewOverwrite {
            destination: destination.clone(),
            source,
        },
        &mut generation,
    );
    let retry = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.overwrite.is_some() || view.error.is_some()
    })
    .await;
    assert_eq!(retry.error, None);
    let confirmed = retry.overwrite.clone().unwrap();
    assert_eq!(confirmed.destination, destination);
    assert_ne!(confirmed.read, first_review.read);
    files.editor_action(
        &mut client,
        generation,
        EditorAction::ConfirmOverwrite(confirmed),
        &mut generation,
    );

    let saved = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.saved_as.is_some() || view.error.is_some()
    })
    .await;
    assert_eq!(saved.error, None);
    assert_eq!(saved.saved_as.as_ref().unwrap().destination, destination);
    assert!(saved.overwrite.is_none());
    assert_eq!(fs::read(root.join("notes.md")).unwrap(), b"new notes\n");
    assert_eq!(fs::read(root.join("readme.md")).unwrap(), b"new notes\n");
    workspace.stop(client).await;
}
