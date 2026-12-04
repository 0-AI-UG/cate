use super::*;
use crate::native_ui::editor::EditorSnapshot;
use cate_protocol::file_rpc::FileEntryKind;
use std::os::unix::fs::symlink;

async fn editor_state(
    snapshots: &mut watch::Receiver<Snapshot>,
    stage: &str,
    ready: impl Fn(u64, &EditorSnapshot) -> bool,
) -> (u64, Arc<EditorSnapshot>) {
    let shown = wait_for_snapshot(snapshots, stage, |snapshot| {
        matches!(&snapshot.screen, Screen::Workspace { files: FilesScreen::Editor(id, editor), .. }
            if !editor.busy && ready(*id, editor))
    })
    .await;
    let Screen::Workspace {
        files: FilesScreen::Editor(id, editor),
        ..
    } = shown.screen
    else {
        unreachable!();
    };
    (id, editor)
}

fn path(value: &str) -> FilePath {
    FilePath::Utf8(value.into())
}

#[tokio::test]
async fn save_as_uses_the_admitted_source_and_never_writes_a_cancelled_or_escaping_destination() {
    tokio::time::timeout(Duration::from_secs(30), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("work");
        let outside = fixture.root().join("outside");
        fs::create_dir_all(project.join("notes/reserved")).unwrap();
        fs::create_dir(&outside).unwrap();
        let project = project.canonicalize().unwrap();
        symlink(&outside, project.join("escape")).unwrap();
        let original = "Source document\n";
        let draft = "Unwritten draft for the selected destination\n";
        fs::write(project.join("notes/source.txt"), original).unwrap();
        fs::write(project.join("notes/existing.txt"), "Destination preimage\n").unwrap();
        let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_presence, presence_input) = watch::channel(None);
        let (draft_input, drafts) = watch::channel(None);
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner {
            incoming,
            demanded_canvas,
            presence_input,
            drafts,
            editor_generation: 0,
            ssh_launcher: fixture.root().join("unused-ssh"),
            ssh_helper: std::env::current_exe().unwrap(),
            ssh_prompt_root: fixture.root().to_owned(),
            ssh_scope: None,
            ssh_releases: None,
            exports: None,
            updates,
            closing,
            quit_blockers: Default::default(),
        };
        let actions = tokio::spawn(async move {
            let folder = DesktopWorkspace::Local(project.clone());
            let files = |intent| Request::Files { folder: folder.clone(), intent };
            requests.send(Request::Open(project.clone())).await.unwrap();
            let trust = wait_for_snapshot(&mut snapshots, "trust prompt", |state| {
                matches!(state.screen, Screen::Trust { .. })
            }).await;
            let Screen::Trust { request, .. } = trust.screen else { unreachable!() };
            requests.send(Request::AnswerTrust { request, trusted: true }).await.unwrap();
            wait_for_snapshot(&mut snapshots, "workspace file attachment", |state| matches!(&state.screen,
                Screen::Workspace { document: Some(document), .. } if document.file_attachment.is_some()
            )).await;
            requests.send(files(FilesIntent::Open)).await.unwrap();
            let root = wait_for_snapshot(&mut snapshots, "workspace root listing", |state| matches!(&state.screen,
                Screen::Workspace { files: FilesScreen::Browse(browse), .. } if browse.page.is_some()
            )).await;
            let Screen::Workspace { files: FilesScreen::Browse(root), .. } = root.screen else { unreachable!() };
            let notes = &root.page.as_ref().unwrap().entries.iter().find(|row|
                row.kind == FileEntryKind::Directory && row.name == FilePath::UnixBytes(b"notes".to_vec())
            ).unwrap().name;
            let notes = root.directory.join_name(notes).unwrap();
            requests.send(files(FilesIntent::Action(FilesAction::Expand(notes.clone())))).await.unwrap();
            let name = FilePath::UnixBytes(b"source.txt".to_vec());
            wait_for_snapshot(&mut snapshots, "notes folder listing", |state| {
                let Screen::Workspace { files: FilesScreen::Browse(browse), .. } = &state.screen else {
                    return false;
                };
                browse.directory == notes && browse.page.as_ref().is_some_and(|page| {
                    page.entries.iter().any(|entry| entry.kind == FileEntryKind::File && entry.name == name)
                })
            }).await;
            let source = notes.join_name(&name).unwrap();
            requests.send(files(FilesIntent::Action(FilesAction::OpenFile(source)))).await.unwrap();
            let (editor, source) = editor_state(&mut snapshots, "source editor", |_, editor| {
                editor.text.as_deref() == Some(original) && editor.draft_basis.is_some()
            }).await;
            let act = |action| files(FilesIntent::Editor(editor, action));
            draft_input.send_replace(Some(EditorDraft {
                folder: folder.clone(),
                editor,
                input: EditorDraftInput {
                    revision: 1,
                    basis: source.draft_basis.clone().unwrap(),
                    text: Some(draft.into()),
                },
            }));
            let (_, visible) = editor_state(&mut snapshots, "acknowledged draft", |id, source| {
                id == editor && source.text.as_deref() == Some(draft) && source.copy_source.is_some()
            }).await;
            let copy = |destination, create_parents, visible: &EditorSnapshot| {
                act(EditorAction::SaveAs {
                    destination: path(destination),
                    source: visible.copy_source.clone().unwrap(),
                    create_parents,
                })
            };
            requests.send(copy("notes/new-name.txt", false, &visible)).await.unwrap();
            let (_, named) = editor_state(&mut snapshots, "copy in the selected folder", |id, state| {
                id == editor && state.saved_as.as_ref().is_some_and(|saved| {
                    saved.destination == path("notes/new-name.txt")
                })
            }).await;
            assert_eq!(fs::read_to_string(project.join("notes/new-name.txt")).unwrap(), draft);
            assert_eq!(fs::read_to_string(project.join("notes/source.txt")).unwrap(), original);

            requests.send(copy("notes/reserved", false, &named)).await.unwrap();
            let (_, rejected) = editor_state(&mut snapshots, "directory save rejection", |_, editor| {
                editor.error.is_some()
            }).await;
            assert!(rejected.saved_as.is_none());
            assert!(project.join("notes/reserved").is_dir());
            assert!(fs::read_dir(project.join("notes/reserved")).unwrap().next().is_none());
            assert_eq!(rejected.text.as_deref(), Some(draft));

            let existing = path("notes/existing.txt");
            let review = |visible: &EditorSnapshot| act(EditorAction::ReviewOverwrite {
                destination: existing.clone(), source: visible.save_source.clone().unwrap(),
            });
            requests.send(review(&rejected)).await.unwrap();
            let (_, preview) = editor_state(&mut snapshots, "overwrite preview", |_, editor| {
                editor.overwrite.is_some()
            }).await;
            let confirmation = preview.overwrite.clone().unwrap();
            assert_eq!(confirmation.destination, existing);
            requests.send(act(EditorAction::CancelOverwrite)).await.unwrap();
            requests.send(act(EditorAction::ConfirmOverwrite(confirmation))).await.unwrap();
            let (_, cancelled) = editor_state(&mut snapshots, "retired confirmation", |_, editor| {
                editor.overwrite.is_none() && !editor.checking_destination && editor.save_source.is_some()
            }).await;
            assert_eq!(fs::read_to_string(project.join("notes/existing.txt")).unwrap(), "Destination preimage\n");
            assert_eq!(cancelled.text.as_deref(), Some(draft));

            requests.send(copy("escape/out.txt", true, &cancelled)).await.unwrap();
            let (_, fenced) = editor_state(&mut snapshots, "escaping destination rejection", |_, editor| {
                editor.error.is_some()
            }).await;
            assert!(fenced.saved_as.is_none());
            assert!(fs::read_dir(&outside).unwrap().next().is_none());
            assert_eq!(fenced.text.as_deref(), Some(draft));

            let nested = path("exports/new/notes.txt");
            assert!(!project.join("exports").exists());
            requests.send(copy("exports/new/notes.txt", true, &fenced)).await.unwrap();
            let (same_id, saved) = editor_state(&mut snapshots, "copy and missing parent folders", |_, editor| {
                editor.saved_as.as_ref().is_some_and(|receipt| receipt.destination == nested)
            }).await;
            assert_eq!(same_id, editor);
            let receipt = saved.saved_as.clone().unwrap();
            assert_eq!(fs::read_to_string(project.join("exports/new/notes.txt")).unwrap(), draft);
            assert_eq!(fs::read_to_string(project.join("notes/existing.txt")).unwrap(), "Destination preimage\n");
            requests.send(act(EditorAction::OpenSavedCopy(receipt.clone()))).await.unwrap();
            let (_, opened) = editor_state(&mut snapshots, "distinct editor for the saved copy", |id, editor_state| {
                id != editor && editor_state.text.as_deref() == Some(draft) && editor_state.save_source.is_some()
            }).await;
            assert_ne!(opened.save_source.as_ref().unwrap().buffer, receipt.buffer);
            assert_eq!(fs::read_to_string(project.join("notes/source.txt")).unwrap(), original);
            shutdown.send_replace(true);
        });
        Box::pin(owner.drive(device.workspaces())).await.unwrap();
        let outcome = actions.await;
        for mut child in device.finish_exit().await.unwrap() {
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
            }
            child.wait().unwrap();
        }
        outcome.unwrap();
    })).await.expect("native Save As worker did not settle");
}
