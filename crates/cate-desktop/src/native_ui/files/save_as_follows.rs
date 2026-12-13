//! Save As in document panels, against a real runtime and files.

use super::typing_after_save::draft;
use super::*;
use crate::native_ui::editor::{EditorAction, EditorSnapshot};
use cate_client::LayoutHistoryDirection;
use cate_model::{Batch, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId};

const ORIGINAL: &str = "base\n";
const SHOWN: &str = "base\nshown\n";
const LATER: &str = "base\nshown\nlater\n";

fn create(panel: &str, path: &str) -> Operation {
    Operation::CreatePanel {
        id: PanelId::new(panel).unwrap(),
        panel: Panel {
            kind: PanelKind::Editor,
            title: path.into(),
            canvas: None,
            worktree: None,
            fields: [("filePath".into(), serde_json::to_value(file(path)).unwrap())].into(),
        },
        target: if panel == "one" {
            PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("stack").unwrap(),
            }
        } else {
            PlacementTarget::Tab {
                stack: DockId::new("stack").unwrap(),
                index: 1,
            }
        },
    }
}

struct Panels {
    client: LocalReconnectSession,
    files: FilesPanels,
    generation: u64,
}

impl Panels {
    async fn open(workspace: &Workspace, shown: &[(&str, &str)]) -> Self {
        let (mut client, mut files) = workspace.open(true).await;
        assert_eq!(client.new_files_view(), files.view());
        assert!(files.close(&mut client));
        client.release_files_view(files.view());
        client
            .submit(Batch {
                operations: shown
                    .iter()
                    .map(|(panel, path)| create(panel, path))
                    .collect(),
                discard: Default::default(),
            })
            .unwrap();
        Self {
            client,
            files: FilesPanels::new(false),
            generation: 0,
        }
    }

    /// One round of the worker's loop.
    async fn round(&mut self) {
        self.files.reconcile(&mut self.client);
        self.files
            .follow_document(&mut self.client, &mut None, &mut self.generation)
            .await;
    }

    fn view(&mut self, panel: &str) -> Option<(u64, Arc<EditorSnapshot>)> {
        let session = self.files.get_mut(&PanelId::new(panel).unwrap())?;
        match session.screen() {
            FilesScreen::Editor(id, view) => Some((id, view)),
            _ => None,
        }
    }

    async fn editor(
        &mut self,
        panel: &str,
        what: &str,
        ready: impl Fn(&EditorSnapshot) -> bool,
    ) -> (u64, Arc<EditorSnapshot>) {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            self.round().await;
            if let Some((id, view)) = self.view(panel)
                && !view.busy
                && ready(&view)
            {
                return (id, view);
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}: {:?}",
                self.view(panel).map(|(_, view)| (
                    view.text.clone(),
                    view.busy,
                    view.error.clone()
                ))
            );
            let retry = self
                .files
                .retry_deadline()
                .unwrap_or(deadline)
                .min(deadline);
            tokio::select! {
                step = self.client.step() => { let _ = step; }
                () = tokio::time::sleep_until(retry) => {}
            }
        }
    }

    /// Types SHOWN in `panel`.
    async fn type_shown(&mut self, panel: &str) -> (u64, Arc<EditorSnapshot>) {
        let (id, opened) = self
            .editor(panel, "the opened file", |view| view.draft_basis.is_some())
            .await;
        let basis = opened.draft_basis.clone().unwrap();
        self.files
            .with_editor(id)
            .unwrap()
            .draft(id, &draft(1, &basis, SHOWN, None));
        self.editor(panel, "the typed text", |view| {
            !view.unsent && view.save_source.is_some()
        })
        .await
    }

    /// Types SHOWN in `panel` and saves it as the new file `destination`.
    async fn save_as(&mut self, panel: &str, destination: &str) -> (u64, Arc<EditorSnapshot>) {
        let (id, typed) = self.type_shown(panel).await;
        let action = EditorAction::SaveAs {
            destination: file(destination),
            source: typed.copy_source.clone().unwrap(),
            create_parents: true,
        };
        self.act(id, action);
        (id, typed)
    }

    /// Picks b.txt in Save As and replaces it.
    async fn replace_b(&mut self, editor: u64, view: &EditorSnapshot) {
        let action = EditorAction::ReviewOverwrite {
            destination: file("b.txt"),
            source: view.save_source.clone().unwrap(),
        };
        self.act(editor, action);
        let (_, review) = self
            .editor("one", "Replace it?", |view| view.overwrite.is_some())
            .await;
        let confirmed = review.overwrite.clone().unwrap();
        self.act(editor, EditorAction::ConfirmOverwrite(confirmed));
    }

    fn act(&mut self, editor: u64, action: EditorAction) {
        let session = self.files.with_editor(editor).unwrap();
        session.editor_action(&mut self.client, editor, action, &mut 0);
    }

    fn named(&self, panel: &str) -> (String, FilePath) {
        let projection = self.client.session().core().projection().unwrap();
        let record = &projection.confirmed().document.panels[&PanelId::new(panel).unwrap()];
        (record.title.clone(), record.editor_file_path().unwrap())
    }

    /// The text the runtime gives a new Editor of `path`, and whether it is
    /// unsaved.
    async fn reopened(&mut self, path: &str) -> (String, bool) {
        self.client
            .submit(Batch {
                operations: vec![create("again", path)],
                discard: Default::default(),
            })
            .unwrap();
        let (_, view) = self
            .editor("again", "the reopened file", |view| view.text.is_some())
            .await;
        (view.text.as_deref().unwrap().to_owned(), view.dirty)
    }
}

#[tokio::test]
async fn save_as_takes_the_panel_to_the_new_file_and_leaves_the_source_as_on_disk() {
    let workspace = Workspace::start(&[("notes/a.txt", ORIGINAL.as_bytes())]).await;
    let root = workspace.paths.workspace().to_owned();
    let mut panels = Panels::open(&workspace, &[("one", "notes/a.txt")]).await;
    let (id, typed) = panels.save_as("one", "notes/new/b.txt").await;
    // The view types on before it hears of the new file.
    let basis = typed.draft_basis.clone().unwrap();
    panels
        .files
        .with_editor(id)
        .unwrap()
        .draft(id, &draft(2, &basis, LATER, None));

    // Closing a panel or the window settles the Editors first.
    assert!(panels.files.settle(&mut panels.client, None).await);
    let (same, view) = panels
        .editor("one", "the new file", |view| view.saved_as.is_some())
        .await;
    assert_eq!(same, id, "the view and its keyboard stay");
    assert_eq!(view.error, None);
    assert_eq!(view.path, Some(file("notes/new/b.txt")));
    assert_eq!((view.text.as_deref(), view.dirty), (Some(LATER), true));
    assert_eq!((&view.error, view.conflict), (&None, false));
    assert!(!view.history.can_redo);
    assert_eq!(
        panels.named("one"),
        ("b.txt".into(), file("notes/new/b.txt"))
    );
    assert_eq!(
        fs::read_to_string(root.join("notes/new/b.txt")).unwrap(),
        SHOWN
    );
    assert_eq!(
        fs::read_to_string(root.join("notes/a.txt")).unwrap(),
        ORIGINAL
    );

    // Command-S now means the new file.
    let save = view.observe_save(2, LATER.into()).unwrap();
    panels.act(id, EditorAction::Save(save));
    panels
        .editor("one", "the saved file", |view| !view.dirty)
        .await;
    assert_eq!(
        fs::read_to_string(root.join("notes/new/b.txt")).unwrap(),
        LATER
    );

    // Undo of the layout never takes the Editor back.
    let _ = panels
        .client
        .submit_layout_history(LayoutHistoryDirection::Undo);
    assert_eq!(
        panels.reopened("notes/a.txt").await,
        (ORIGINAL.into(), false)
    );
    let (_, view) = panels.editor("one", "the new file", |_| true).await;
    assert_eq!(view.path, Some(file("notes/new/b.txt")));
    workspace.stop(panels.client).await;
}

#[tokio::test]
async fn save_as_leaves_the_source_unsaved_in_another_editor() {
    let workspace = Workspace::start(&[("a.txt", ORIGINAL.as_bytes())]).await;
    let mut panels = Panels::open(&workspace, &[("one", "a.txt"), ("two", "a.txt")]).await;
    panels
        .editor("two", "the second Editor", |view| {
            view.draft_basis.is_some()
        })
        .await;
    panels.save_as("one", "b.txt").await;
    let (_, view) = panels
        .editor("one", "the new file", |view| view.saved_as.is_some())
        .await;
    assert_eq!((view.text.as_deref(), view.dirty), (Some(SHOWN), false));
    let (_, other) = panels
        .editor("two", "the shared draft", |view| {
            view.text.as_deref() == Some(SHOWN)
        })
        .await;
    assert!(other.dirty && other.error.is_none());
    assert_eq!(panels.named("two"), ("a.txt".into(), file("a.txt")));
    workspace.stop(panels.client).await;
}

#[tokio::test]
async fn save_as_replaces_a_file_that_another_panel_shows_but_not_its_unsaved_text() {
    let workspace =
        Workspace::start(&[("a.txt", ORIGINAL.as_bytes()), ("b.txt", b"target\n")]).await;
    let target = workspace.paths.workspace().join("b.txt");
    let mut panels = Panels::open(&workspace, &[("one", "a.txt"), ("two", "b.txt")]).await;
    let (other, shown) = panels
        .editor("two", "the target's Editor", |view| {
            view.draft_basis.is_some()
        })
        .await;
    let basis = shown.draft_basis.clone().unwrap();
    panels
        .files
        .with_editor(other)
        .unwrap()
        .draft(other, &draft(1, &basis, "target\ntheirs\n", None));
    let (_, theirs) = panels
        .editor("two", "their draft", |view| {
            !view.unsent && view.save_source.is_some()
        })
        .await;

    let (id, typed) = panels.type_shown("one").await;
    panels.replace_b(id, &typed).await;
    let (_, refused) = panels
        .editor("one", "the refusal", |view| view.error.is_some())
        .await;
    assert!(refused.error.as_ref().unwrap().contains("unsaved changes"));
    assert_eq!(
        (refused.text.as_deref(), refused.dirty),
        (Some(SHOWN), true)
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "target\n");

    let save = theirs.observe_save(1, "target\ntheirs\n".into()).unwrap();
    panels.act(other, EditorAction::Save(save));
    panels
        .editor("two", "their saved file", |view| !view.dirty)
        .await;
    panels.replace_b(id, &refused).await;
    let (_, view) = panels
        .editor("one", "the replaced file", |view| view.saved_as.is_some())
        .await;
    assert_eq!((view.text.as_deref(), view.dirty), (Some(SHOWN), false));
    assert_eq!(fs::read_to_string(&target).unwrap(), SHOWN);
    let (_, both) = panels
        .editor("two", "the same text", |view| {
            view.text.as_deref() == Some(SHOWN)
        })
        .await;
    assert!(!both.dirty && both.error.is_none());
    workspace.stop(panels.client).await;
}

#[tokio::test]
async fn text_someone_else_typed_in_the_source_keeps_the_editor_there() {
    let workspace = Workspace::start(&[("a.txt", ORIGINAL.as_bytes())]).await;
    let mut panels = Panels::open(&workspace, &[("one", "a.txt")]).await;
    let (mut peer, mut peer_files) = workspace.open_as("peer", false).await;
    let (id, typed) = panels.save_as("one", "b.txt").await;
    peer_files.open_canvas_at(&mut peer, file("a.txt"), None, &mut 0);
    let (peer_id, view) =
        typing_after_save::editor(&mut peer_files, &mut peer, "the shared draft", |view| {
            view.text.as_deref() == Some(SHOWN)
        })
        .await;
    // The copy is written and open, and only the document is still to change.
    timeout(Duration::from_secs(8), async {
        while panels.files.with_editor(id).unwrap().saved_file().is_none() {
            panels.files.reconcile(&mut panels.client);
            panels.client.step().await.unwrap();
        }
    })
    .await
    .expect("the copy opens");
    let basis = view.draft_basis.clone().unwrap();
    let theirs = format!("peer\n{SHOWN}");
    peer_files.draft(peer_id, &draft(1, &basis, &theirs, None));
    typing_after_save::editor(&mut peer_files, &mut peer, "the peer's edit", |view| {
        !view.unsent
    })
    .await;

    let basis = typed.draft_basis.clone().unwrap();
    panels
        .files
        .with_editor(id)
        .unwrap()
        .draft(id, &draft(2, &basis, LATER, None));
    let (_, view) = panels
        .editor("one", "the kept file", |view| view.error.is_some())
        .await;
    assert_eq!(view.path, Some(file("a.txt")));
    assert_eq!(view.text.as_deref(), Some(LATER));
    assert!(view.dirty);
    assert_eq!(panels.named("one"), ("a.txt".into(), file("a.txt")));
    let (_, theirs_now) =
        typing_after_save::editor(&mut peer_files, &mut peer, "their text", |view| {
            !view.unsent
        })
        .await;
    assert_eq!(theirs_now.text.as_deref(), Some(theirs.as_str()));
    peer.stop();
    workspace.stop(panels.client).await;
}

#[tokio::test]
async fn text_typed_after_save_as_survives_a_runtime_that_dies_meanwhile() {
    let mut followed = 0;
    for steps in 0..24 {
        let mut workspace = Workspace::start(&[("a.txt", ORIGINAL.as_bytes())]).await;
        let root = workspace.paths.workspace().to_owned();
        let mut panels = Panels::open(&workspace, &[("one", "a.txt")]).await;
        let (id, typed) = panels.save_as("one", "b.txt").await;
        let basis = typed.draft_basis.clone().unwrap();
        panels
            .files
            .with_editor(id)
            .unwrap()
            .draft(id, &draft(2, &basis, LATER, None));
        for _ in 0..steps {
            panels.round().await;
            let _ = timeout(Duration::from_millis(100), panels.client.step()).await;
        }
        let pid = Pid::from_raw(workspace.runtime.id().try_into().unwrap()).unwrap();
        kill_process(pid, Signal::KILL).unwrap();
        let _ = workspace.runtime.wait().await;
        panels.client.stop();
        panels.files.reconcile(&mut panels.client);
        let (_, view) = panels.view("one").expect("the Editor stays");
        assert_eq!(view.text.as_deref(), Some(LATER), "{steps}");

        workspace.restart().await;
        panels.client.retry().unwrap();
        let mut decided = false;
        let view = loop {
            let (_, view) = panels
                .editor("one", "the next answer", |view| {
                    view.disk.is_some() && (view.save_reconciliation.is_some() || !view.unsent)
                })
                .await;
            assert_eq!(view.text.as_deref(), Some(LATER), "{steps}");
            let Some(observed) = view.save_reconciliation.clone() else {
                break view;
            };
            assert!(!decided, "{steps}: one Retry decides the save");
            decided = true;
            panels.act(id, EditorAction::ReconcileSave(observed));
        };
        assert!(view.dirty && !view.conflict, "{steps}: {:?}", view.error);
        assert_eq!(view.path, Some(panels.named("one").1), "{steps}");
        assert_eq!(
            fs::read_to_string(root.join("a.txt")).unwrap(),
            ORIGINAL,
            "{steps}"
        );
        if view.path == Some(file("b.txt")) {
            followed += 1;
            assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), SHOWN);
            assert_eq!(panels.reopened("a.txt").await, (ORIGINAL.into(), false));
        }
        workspace.stop(panels.client).await;
    }
    assert!(followed > 0, "no runtime lived until the copy was written");
}
