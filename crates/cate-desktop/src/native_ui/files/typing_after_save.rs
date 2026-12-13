//! Typing on right after Save, against a real runtime and file.

use super::*;
use crate::native_ui::editor::{
    ConflictChoice, DraftBasis, EditorAction, EditorDraftInput, EditorSnapshot, ObservedSave,
};

const SHOWN: &str = "base\nshown\n";
const LATER: &str = "base\nshown\nlater\n";

fn draft(
    revision: u64,
    basis: &DraftBasis,
    text: &str,
    save: Option<&Arc<ObservedSave>>,
) -> EditorDraftInput {
    EditorDraftInput {
        revision,
        basis: basis.clone(),
        text: Some(text.into()),
        save: save.cloned(),
    }
}

async fn editor(
    files: &mut FilesSession,
    client: &mut LocalReconnectSession,
    what: &str,
    ready: impl Fn(&EditorSnapshot) -> bool,
) -> (u64, Arc<EditorSnapshot>) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        files.reconcile(client);
        if let FilesScreen::Editor(id, view) = files.screen()
            && !view.busy
            && ready(&view)
        {
            return (id, view);
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        let retry = files.retry_deadline().unwrap_or(deadline).min(deadline);
        tokio::select! {
            step = client.step() => { let _ = step; }
            () = tokio::time::sleep_until(retry) => {}
        }
    }
}

/// Opens `notes.txt`, types `SHOWN`, saves and types `LATER`, all before the
/// runtime hears of any of it.
async fn type_save_type(
    client: &mut LocalReconnectSession,
    files: &mut FilesSession,
) -> (u64, DraftBasis) {
    let mut generation = 0;
    files.open_canvas_at(client, file("notes.txt"), None, &mut generation);
    let (id, view) = editor(files, client, "the opened file", |view| {
        view.draft_basis.is_some()
    })
    .await;
    let basis = view.draft_basis.clone().unwrap();
    files.draft(id, &draft(1, &basis, SHOWN, None));
    let save = view.observe_save(1, SHOWN.into()).unwrap();
    files.draft(id, &draft(2, &basis, LATER, Some(&save)));
    files.editor_action(client, id, EditorAction::Save(save), &mut generation);
    (id, basis)
}

#[tokio::test]
async fn the_file_gets_the_text_of_the_save_and_the_runtime_keeps_the_rest() {
    let workspace = Workspace::start(&[("notes.txt", b"base\n")]).await;
    let path = workspace.paths.workspace().join("notes.txt");
    let (mut client, mut files) = workspace.open(true).await;
    let (id, basis) = type_save_type(&mut client, &mut files).await;
    files.reconcile(&mut client);
    // Closing the panel or the window waits while the Editor is sending.
    timeout(Duration::from_secs(8), async {
        while files.editor_sending() {
            assert_eq!(files.editor_undelivered(), None);
            client.step().await.unwrap();
            files.reconcile(&mut client);
        }
    })
    .await
    .expect("the Editor finishes sending");
    let (_, view) = editor(&mut files, &mut client, "the later text", |view| {
        !view.unsent
    })
    .await;
    assert_eq!(view.text.as_deref(), Some(LATER));
    assert!(view.dirty && view.error.is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), SHOWN);

    // Two quick saves with typing before, between and after them.
    let mut generation = 0;
    let texts = [
        format!("{LATER}a"),
        format!("{LATER}ab"),
        format!("{LATER}abc"),
    ];
    let first = view.observe_save(3, texts[0].as_str().into()).unwrap();
    let second = view.observe_save(4, texts[1].as_str().into()).unwrap();
    files.draft(id, &draft(3, &basis, &texts[0], None));
    files.editor_action(&mut client, id, EditorAction::Save(first), &mut generation);
    files.reconcile(&mut client);
    files.draft(id, &draft(4, &basis, &texts[1], None));
    files.editor_action(
        &mut client,
        id,
        EditorAction::Save(Arc::clone(&second)),
        &mut generation,
    );
    files.draft(id, &draft(5, &basis, &texts[2], Some(&second)));
    let (_, view) = editor(&mut files, &mut client, "the last text", |view| {
        !view.unsent
    })
    .await;
    assert_eq!(view.text.as_deref(), Some(texts[2].as_str()));
    assert!(view.dirty && view.error.is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), texts[1]);

    // Another device finds the later typing as an unsaved draft.
    let (mut other, mut other_files) = workspace.open_as("other-device", false).await;
    other_files.open_canvas_at(&mut other, file("notes.txt"), None, &mut generation);
    let (_, view) = editor(&mut other_files, &mut other, "the shared draft", |view| {
        view.text.is_some()
    })
    .await;
    assert_eq!(view.text.as_deref(), Some(texts[2].as_str()));
    assert!(view.dirty);
    other.stop();
    workspace.stop(client).await;
}

#[tokio::test]
async fn a_peer_edit_still_blocks_the_save_and_both_texts_stay() {
    let workspace = Workspace::start(&[("notes.txt", b"base\n")]).await;
    let path = workspace.paths.workspace().join("notes.txt");
    let (mut client, mut files) = workspace.open(true).await;
    let (mut peer, mut peer_files) = workspace.open_as("peer", false).await;
    let mut generation = 0;
    peer_files.open_canvas_at(&mut peer, file("notes.txt"), None, &mut generation);
    let (peer_id, view) = editor(&mut peer_files, &mut peer, "the peer's file", |view| {
        view.draft_basis.is_some()
    })
    .await;

    let basis = view.draft_basis.clone().unwrap();
    let (_, _) = type_save_type(&mut client, &mut files).await;
    peer_files.draft(peer_id, &draft(1, &basis, "peer\nbase\n", None));
    editor(&mut peer_files, &mut peer, "the peer's edit", |view| {
        !view.unsent
    })
    .await;

    let (_, view) = editor(&mut files, &mut client, "the conflict", |view| {
        view.conflict
    })
    .await;
    assert_eq!(view.text.as_deref(), Some(LATER));
    assert!(view.dirty && view.error.is_some());
    assert_eq!(fs::read_to_string(&path).unwrap(), "base\n");
    peer.stop();
    workspace.stop(client).await;
}

#[tokio::test]
async fn later_typing_survives_a_runtime_that_dies_during_the_save() {
    for steps in 0..18 {
        let mut workspace = Workspace::start(&[("notes.txt", b"base\n")]).await;
        let path = workspace.paths.workspace().join("notes.txt");
        let (mut client, mut files) = workspace.open(true).await;
        let (id, _) = type_save_type(&mut client, &mut files).await;
        for _ in 0..steps {
            files.reconcile(&mut client);
            let _ = timeout(Duration::from_millis(300), client.step()).await;
        }
        let pid = Pid::from_raw(workspace.runtime.id().try_into().unwrap()).unwrap();
        kill_process(pid, Signal::KILL).unwrap();
        let _ = workspace.runtime.wait().await;
        client.stop();
        files.reconcile(&mut client);
        let FilesScreen::Editor(_, view) = files.screen() else {
            panic!("the Editor went away with the runtime");
        };
        assert_eq!(view.text.as_deref(), Some(LATER), "{steps}");
        assert!(view.dirty, "{steps}");
        let found = fs::read_to_string(&path).unwrap();
        assert!(["base\n", SHOWN].contains(&found.as_str()), "{found:?}");

        let engine = std::env::var_os("CATE_TEST_ENGINE").unwrap();
        workspace.runtime = FixtureProcess::spawn(
            Command::new(engine)
                .arg("serve")
                .arg(workspace.paths.workspace())
                .arg("--data-root")
                .arg(workspace.paths.data_root())
                .current_dir(workspace.fixture.root()),
        )
        .unwrap();
        workspace.runtime.read_json("").await.unwrap();
        client.retry().unwrap();
        // The runtime may first ask about the interrupted save, and the view
        // about a draft whose edit got no answer. The text stays throughout.
        let mut generation = 0;
        let mut checks = 0;
        loop {
            let (_, view) = editor(&mut files, &mut client, "the next answer", |view| {
                view.disk.is_some()
                    && (view.save_reconciliation.is_some()
                        || view.resolution.is_some()
                        || !view.unsent)
            })
            .await;
            assert_eq!(view.text.as_deref(), Some(LATER), "{steps}");
            assert!(view.dirty, "{steps}");
            let action = if let Some(observed) = view.save_reconciliation.clone() {
                // A runtime killed while it writes can stay unsure of the
                // result. The text then stays here, unsaved.
                checks += 1;
                if checks > 3 {
                    assert_eq!(files.editor_undelivered(), Some(2), "{steps}");
                    break;
                }
                EditorAction::ReconcileSave(observed)
            } else if let Some(observed) = view.resolution.clone() {
                EditorAction::ResolveConflict {
                    observed,
                    choice: ConflictChoice::KeepDraft,
                }
            } else {
                assert!(!view.unsent, "{steps}");
                break;
            };
            files.editor_action(&mut client, id, action, &mut generation);
        }
        let found = fs::read_to_string(&path).unwrap();
        assert!(["base\n", SHOWN].contains(&found.as_str()), "{found:?}");
        workspace.stop(client).await;
    }
}
