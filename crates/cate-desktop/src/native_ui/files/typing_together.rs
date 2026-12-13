//! Several Editors of one file against a real runtime, typing at once.

use super::typing_after_save::draft;
use super::*;
use crate::native_ui::editor::{EditorAction, EditorDraftInput, EditorSnapshot};
use cate_client::EditorHistoryDirection;

/// A window: its own connection, with the Editors it shows.
struct Window {
    client: LocalReconnectSession,
    editors: Vec<FilesSession>,
    revision: u64,
}

impl Window {
    async fn open(workspace: &Workspace, name: &str, editors: u64) -> Self {
        let (mut client, first) = workspace.open_as(name, true).await;
        let mut sessions = vec![first];
        for view in 1..editors {
            let mut session = FilesSession::new(FilesView::new(view + 1));
            session.reconcile(&mut client);
            sessions.push(session);
        }
        for session in &mut sessions {
            session.open_canvas_at(&mut client, file("notes.txt"), None, &mut 0);
        }
        Self {
            client,
            editors: sessions,
            revision: 0,
        }
    }

    fn view(&self, editor: usize) -> (u64, Arc<EditorSnapshot>) {
        match self.editors[editor].screen() {
            FilesScreen::Editor(id, view) => (id, view),
            _ => panic!("the Editor is not open"),
        }
    }

    /// Types `text` over what the Editor shows now.
    fn type_text(&mut self, editor: usize, text: &str) {
        let (id, view) = self.view(editor);
        self.revision += 1;
        let basis = view.draft_basis.clone().unwrap();
        let input = EditorDraftInput {
            base: Arc::clone(view.text.as_ref().unwrap()),
            ..draft(self.revision, &basis, text, None)
        };
        self.editors[editor].draft(id, &input);
    }

    fn history(&mut self, editor: usize, direction: EditorHistoryDirection) {
        let (id, view) = self.view(editor);
        let source = view.save_source.clone().expect("a settled Editor");
        let action = EditorAction::History { direction, source };
        self.editors[editor].editor_action(&mut self.client, id, action, &mut 0);
    }

    fn settled(&self, text: &str) -> bool {
        self.editors.iter().all(|editor| {
            matches!(editor.screen(), FilesScreen::Editor(_, view)
                if view.text.as_deref() == Some(text)
                    && !view.busy && !view.unsent && view.save_source.is_some())
        })
    }

    fn shown(&self) -> Vec<String> {
        self.editors
            .iter()
            .map(|editor| match editor.screen() {
                FilesScreen::Editor(_, view) => {
                    format!("{:?} unsent={} {:?}", view.text, view.unsent, view.error)
                }
                _ => "no Editor".into(),
            })
            .collect()
    }

    async fn advance(&mut self) {
        for editor in &mut self.editors {
            editor.reconcile(&mut self.client);
        }
        let _ = timeout(Duration::from_millis(10), self.client.step()).await;
    }
}

async fn settle(windows: &mut [Window], text: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !windows.iter().all(|window| window.settled(text)) {
        assert!(
            Instant::now() < deadline,
            "expected {text:?}, shown: {:#?}",
            windows.iter().map(Window::shown).collect::<Vec<_>>()
        );
        for window in windows.iter_mut() {
            window.advance().await;
        }
    }
}

#[tokio::test]
async fn editors_of_one_file_type_at_once_and_undo_only_their_own_text() {
    let workspace = Workspace::start(&[("notes.txt", b"base\n")]).await;
    let mut windows = [
        Window::open(&workspace, "first-window", 2).await,
        Window::open(&workspace, "second-window", 1).await,
    ];
    settle(&mut windows, "base\n").await;

    windows[0].type_text(0, "one base\n");
    windows[0].type_text(1, "base two\n");
    windows[1].type_text(0, "base\nthree\n");
    settle(&mut windows, "one base two\nthree\n").await;

    windows[0].history(0, EditorHistoryDirection::Undo);
    settle(&mut windows, "base two\nthree\n").await;
    windows[1].history(0, EditorHistoryDirection::Undo);
    settle(&mut windows, "base two\n").await;
    windows[0].history(0, EditorHistoryDirection::Redo);
    settle(&mut windows, "one base two\n").await;

    let [first, mut second] = windows;
    second.client.stop();
    workspace.stop(first.client).await;
}

#[tokio::test]
async fn text_typed_while_the_runtime_is_gone_joins_what_others_typed() {
    let mut workspace = Workspace::start(&[("notes.txt", b"base\n")]).await;
    let mut windows = [
        Window::open(&workspace, "first-window", 1).await,
        Window::open(&workspace, "second-window", 1).await,
    ];
    settle(&mut windows, "base\n").await;
    windows[0].type_text(0, "kept base\n");
    settle(&mut windows, "kept base\n").await;

    // One edit is on its way when the runtime dies, the others follow after.
    windows[0].type_text(0, "kept base one\n");
    windows[0].advance().await;
    let pid = Pid::from_raw(workspace.runtime.id().try_into().unwrap()).unwrap();
    kill_process(pid, Signal::KILL).unwrap();
    assert!(!workspace.runtime.wait().await.unwrap().success());
    windows[0].type_text(0, "kept base one more\n");
    windows[1].type_text(0, "two kept base\n");
    for window in &mut windows {
        window.advance().await;
    }
    workspace.restart().await;
    settle(&mut windows, "two kept base one more\n").await;

    assert_eq!(
        fs::read_to_string(workspace.paths.workspace().join("notes.txt")).unwrap(),
        "base\n"
    );
    let [first, mut second] = windows;
    second.client.stop();
    workspace.stop(first.client).await;
}
