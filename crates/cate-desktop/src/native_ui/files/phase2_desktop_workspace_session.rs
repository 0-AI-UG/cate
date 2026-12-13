use super::*;
use crate::native_ui::files::SearchDismissals;
use crate::native_ui::files_panels::FilesPanels;
use crate::native_ui::repository::file_path_label;
use cate_desktop::LocalDocumentSession;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::ClientId;
use cate_protocol::{ClientDeclaration, file_rpc::search::Search};
use cate_test_support::{FixtureProcess, TestRun};
use rustix::process::{Pid, Signal, kill_process};
use std::{fs, path::Path, process::Command};

#[path = "phase2_desktop_files_presentation.rs"]
mod phase2_desktop_files_presentation;

#[path = "phase2_desktop_files_git_decoration.rs"]
mod phase2_desktop_files_git_decoration;

#[path = "phase2_desktop_editor_view.rs"]
mod phase2_desktop_editor_view;

#[path = "typing_after_save.rs"]
mod typing_after_save;

#[path = "typing_together.rs"]
mod typing_together;

#[path = "save_as_follows.rs"]
mod save_as_follows;

#[path = "saving_after_a_crash.rs"]
mod saving_after_a_crash;

#[path = "phase2_desktop_files_tree_state.rs"]
mod phase2_desktop_files_tree_state;

#[path = "phase2_desktop_worktree_loading.rs"]
mod phase2_desktop_worktree_loading;

#[path = "phase2_desktop_repository_worktrees.rs"]
mod phase2_desktop_repository_worktrees;

struct Workspace {
    fixture: TestRun,
    paths: WorkspacePaths,
    runtime: FixtureProcess,
}

impl Workspace {
    async fn start(files: &[(&str, &[u8])]) -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        for (name, bytes) in files {
            let path = project.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let paths = WorkspacePaths::new(
            &project,
            &DataPaths::new(&fixture.root().join("d")).unwrap(),
        )
        .unwrap();
        let runtime = Self::serve(&fixture, &paths).await;
        Self {
            fixture,
            paths,
            runtime,
        }
    }

    async fn serve(fixture: &TestRun, paths: &WorkspacePaths) -> FixtureProcess {
        let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject a fixture engine");
        let mut runtime = FixtureProcess::spawn(
            Command::new(engine)
                .arg("serve")
                .arg(paths.workspace())
                .arg("--data-root")
                .arg(paths.data_root())
                .current_dir(fixture.root()),
        )
        .unwrap();
        assert_eq!(
            runtime.read_json("").await.unwrap()["runtime_id"],
            paths.runtime_id()
        );
        runtime
    }

    /// Starts a runtime for this workspace again after the last one ended.
    async fn restart(&mut self) {
        self.runtime = Self::serve(&self.fixture, &self.paths).await;
    }

    async fn open(&self, trusted: bool) -> (LocalReconnectSession, FilesSession) {
        self.open_as("files-session-port", trusted).await
    }

    async fn open_as(
        &self,
        client_id: &str,
        trusted: bool,
    ) -> (LocalReconnectSession, FilesSession) {
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new(client_id).unwrap()),
            self.paths.socket(),
            ClientDeclaration {
                public_key: vec![1],
                name: "Desktop workspace Files port".into(),
                features: vec![],
            },
        );
        if trusted {
            assert!(client.enable_trust().unwrap());
        }
        timeout(Duration::from_secs(8), async {
            while connected_epoch(&client).is_none() {
                client.step().await.unwrap();
            }
            if trusted {
                while client.session().trust().unwrap().state() != TrustState::AwaitingDecision {
                    client.step().await.unwrap();
                }
                client.decide_trust(true).unwrap();
                while !client.session().workspace_ready() {
                    client.step().await.unwrap();
                }
                assert_eq!(
                    client.session().trust().unwrap().state(),
                    TrustState::Trusted
                );
            }
        })
        .await
        .unwrap_or_else(|_| panic!("workspace did not connect: {:?}", client.failure()));
        let mut files = FilesSession::new(FilesView::new(1));
        files.reconcile(&mut client);
        files.open(&mut client);
        advance(&mut files, &mut client, |view| {
            view.page.is_some() && !view.listing_pending
        })
        .await;
        (client, files)
    }

    async fn stop(mut self, mut client: LocalReconnectSession) {
        client.stop();
        let pid = Pid::from_raw(self.runtime.id().try_into().unwrap()).unwrap();
        kill_process(pid, Signal::TERM).unwrap();
        assert!(self.runtime.wait().await.unwrap().success());
    }
}

async fn advance(
    files: &mut FilesSession,
    client: &mut LocalReconnectSession,
    ready: impl Fn(&FilesSnapshot) -> bool,
) -> Arc<FilesSnapshot> {
    timeout(Duration::from_secs(8), async {
        loop {
            if let FilesScreen::Browse(snapshot) = files.screen()
                && ready(&snapshot)
            {
                return snapshot;
            }
            client.step().await.unwrap();
            files.reconcile(client);
        }
    })
    .await
    .expect("Files session did not reach the expected state")
}

fn file(path: &str) -> FilePath {
    FilePath::Utf8(path.into())
}

#[tokio::test]
async fn paired_files_use_the_admitted_runtime_path_for_copy_and_drops() {
    let workspace = Workspace::start(&[("notes.txt", b"base\n")]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let paired = DesktopWorkspace::Direct { scope: [12; 32] };
    files.show_root(&paired);
    let FilesScreen::Browse(before) = files.screen() else {
        unreachable!()
    };
    assert!(before.root_path.is_none());

    let root = client.runtime_workspace_location().await.unwrap().unwrap();
    assert_eq!(
        Path::new(&root),
        workspace.paths.workspace().canonicalize().unwrap()
    );
    files.show_root_with_runtime(&paired, Some(&root));
    let FilesScreen::Browse(after) = files.screen() else {
        unreachable!()
    };
    assert_eq!(after.root_path.as_deref(), Some(root.as_str()));
    workspace.stop(client).await;
}

#[tokio::test]
async fn overlapping_editor_captures_return_each_views_own_file() {
    use cate_protocol::file_rpc::text::{Buffer, Open};

    let files = [("left.txt", "left only\n"), ("right.txt", "right txt\n")];
    let workspace =
        Workspace::start(&files.map(|(name, contents)| (name, contents.as_bytes()))).await;
    let (mut client, _files) = workspace.open(true).await;
    let views = [FilesView::new(1), FilesView::new(2)];

    let mut buffers = Vec::new();
    for (view, (name, _)) in views.into_iter().zip(files) {
        client
            .submit_editor(view, EditorCommand::Open(Open { path: file(name) }))
            .unwrap();
        match editor_result(&mut client, view).await.outcome {
            Ok(EditorValue::Head(head)) => buffers.push(head.buffer),
            Err(error) => panic!("Editor open for {name} failed: {error:?}"),
            Ok(_) => panic!("Editor open for {name} did not return a buffer head"),
        }
    }
    assert_ne!(buffers[0], buffers[1]);

    // Both views queue their capture before the shared connection advances.
    for (view, &buffer) in views.into_iter().zip(&buffers) {
        client
            .submit_editor(view, EditorCommand::Capture(Buffer { buffer }))
            .unwrap();
    }
    for ((view, buffer), (name, contents)) in views.into_iter().zip(buffers).zip(files) {
        let result = editor_result(&mut client, view).await;
        assert!(
            matches!(result.command, EditorCommand::Capture(request) if request.buffer == buffer)
        );
        match result.outcome {
            Ok(EditorValue::Capture(capture)) => {
                assert_eq!(capture.head.buffer, buffer, "{name}");
                assert_eq!(capture.text, contents, "{name}");
                assert_eq!(capture.external, None, "{name}");
            }
            Err(error) => panic!("Editor capture for {name} failed: {error:?}"),
            Ok(_) => panic!("Editor capture for {name} did not return text"),
        }
    }
    workspace.stop(client).await;
}

async fn editor_result(client: &mut LocalReconnectSession, view: FilesView) -> EditorResult {
    timeout(Duration::from_secs(8), async {
        loop {
            if let Some(result) = client.take_editor_result(view) {
                return result;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("Editor view must receive its result")
}

#[tokio::test]
async fn expanded_folders_refresh_without_replacing_the_active_listing() {
    let workspace = Workspace::start(&[
        (".gitignore", b"quiet/\n"),
        ("quiet/old.txt", b"old"),
        ("working/current.txt", b"current"),
    ])
    .await;
    for args in [["init", "--quiet"], ["check-ignore", "quiet/old.txt"]] {
        let output = Command::new("/usr/bin/git")
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(workspace.paths.workspace())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }
    let (mut client, mut initial_files) = workspace.open(true).await;
    assert_eq!(client.new_files_view(), initial_files.view());
    assert!(initial_files.close(&mut client));
    client.release_files_view(initial_files.view());
    let panel = PanelId::new("cached-tree-refresh").unwrap();
    client
        .submit(cate_model::Batch {
            operations: vec![cate_model::Operation::CreatePanel {
                id: panel.clone(),
                panel: cate_model::Panel {
                    kind: cate_model::PanelKind::Editor,
                    title: "Files".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: cate_model::PlacementTarget::Window {
                    window: cate_model::WindowId::main(),
                    stack: cate_model::DockId::new("cached-tree-refresh").unwrap(),
                },
            }],
            discard: Default::default(),
        })
        .unwrap();
    let mut panels = FilesPanels::new(false);
    async fn shown(
        panel: &PanelId,
        panels: &mut FilesPanels,
        client: &mut LocalReconnectSession,
        ready: impl Fn(&FilesSnapshot) -> bool,
    ) -> Arc<FilesSnapshot> {
        timeout(Duration::from_secs(8), async {
            loop {
                panels.follow_document(client, &mut None, &mut 0).await;
                panels.reconcile(client);
                if let Some(screen) = panels.screens().remove(panel)
                    && let FilesScreen::Browse(snapshot) = screen.content
                    && ready(&snapshot)
                {
                    return snapshot;
                }
                let retry = panels.retry_deadline();
                tokio::select! {
                    result = client.step() => { result.unwrap(); }
                    () = tokio::time::sleep_until(retry.unwrap_or_else(Instant::now)), if retry.is_some() => {}
                }
            }
        })
        .await
        .expect("Files tree did not refresh")
    }

    shown(&panel, &mut panels, &mut client, |view| view.page.is_some()).await;
    for folder in [b"quiet".as_slice(), b"working".as_slice()] {
        let folder = FilePath::UnixBytes(folder.to_vec());
        panels.get_mut(&panel).unwrap().browse_action(
            &mut client,
            FilesAction::Expand(folder.clone()),
            &mut 0,
        );
        shown(&panel, &mut panels, &mut client, |view| {
            view.directory == folder && view.page.is_some()
        })
        .await;
    }
    let quiet = FilePath::UnixBytes(b"quiet".to_vec());
    let active = shown(&panel, &mut panels, &mut client, |view| {
        view.folder_page(&quiet).is_some()
    })
    .await
    .page
    .clone()
    .unwrap();
    fs::remove_file(workspace.paths.workspace().join("quiet/old.txt")).unwrap();
    fs::write(workspace.paths.workspace().join("quiet/new.txt"), b"new").unwrap();
    let refreshed = shown(&panel, &mut panels, &mut client, |view| {
        view.folder_page(&quiet).is_some_and(|page| {
            page.entries.len() == 1
                && page.entries[0].name == FilePath::UnixBytes(b"new.txt".to_vec())
        })
    })
    .await;
    assert!(Arc::ptr_eq(refreshed.page.as_ref().unwrap(), &active));
    assert!(refreshed.observes_entry_page(&refreshed.directory, &active));
    workspace.stop(client).await;
}

#[tokio::test]
async fn large_files_folder_loads_an_actionable_tail_after_its_first_group() {
    let workspace = Workspace::start(&[]).await;
    let count = cate_protocol::file_rpc::MAX_DIRECTORY_PAGES as usize
        * cate_protocol::file_rpc::MAX_DIRECTORY_ENTRIES;
    let large = workspace.paths.workspace().join("large");
    fs::create_dir(&large).unwrap();
    for index in 0..=count {
        fs::write(large.join(format!("entry-{index:05}")), b"x").unwrap();
    }
    let (mut client, mut files) = workspace.open(false).await;
    let parent = FilePath::UnixBytes(b"large".to_vec());
    files.browse_action(&mut client, FilesAction::Expand(parent.clone()), &mut 0);
    let root = advance(&mut files, &mut client, |view| {
        view.directory == parent && view.page.is_some() && !view.listing_pending
    })
    .await;
    let first = root.page.as_ref().unwrap();
    assert_eq!(first.entries.len(), count);
    assert!(!first.complete);
    files.browse_action(
        &mut client,
        FilesAction::MoreFiles(Arc::clone(first)),
        &mut 0,
    );
    let last = advance(&mut files, &mut client, |view| {
        view.page
            .as_ref()
            .is_some_and(|page| page.complete && page.listing == first.listing)
    })
    .await;
    let page = last.page.as_ref().unwrap();
    assert_eq!(page.page, first.page + 1);
    assert_eq!(page.entries.len(), 1);
    let tail = &page.entries[0].name;
    assert!(first.entries.iter().all(|entry| &entry.name != tail));
    let mut clipboard = FileClipboard::default();
    let folder = DesktopWorkspace::Local(workspace.paths.workspace().to_owned());
    files
        .copy_files(
            &mut client,
            &folder,
            &parent,
            vec![tail.clone()],
            page,
            &mut clipboard,
        )
        .await;
    assert_eq!(clipboard.copied.unwrap().files.len(), 1);
    workspace.stop(client).await;
}

#[tokio::test]
async fn files_sidebar_search_keeps_the_open_editor_and_its_draft() {
    let workspace = Workspace::start(&[("open.txt", b"base\n"), ("other.txt", b"needle\n")]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let mut generation = 0;
    files.open_canvas_at(&mut client, file("open.txt"), Some(1), &mut generation);
    let (id, editor) = timeout(Duration::from_secs(8), async {
        loop {
            files.reconcile(&mut client);
            if let FilesScreen::Editor(id, editor) = files.screen()
                && !editor.busy
                && editor.draft_basis.is_some()
            {
                return (id, editor);
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("Editor loads while the sidebar's listing is active");
    assert_eq!(editor.text.as_deref(), Some("base\n"));
    let listing = files.panel_screen().sidebar.unwrap().page.clone().unwrap();
    files.draft(
        id,
        &EditorDraftInput {
            revision: 1,
            basis: editor.draft_basis.clone().unwrap(),
            text: Some("unsaved\n".into()),
            base: Arc::default(),
            save: None,
        },
    );
    files.browse_action(
        &mut client,
        FilesAction::Search(Search {
            query: "needle".into(),
            mode: SearchMode::Content,
            case_sensitive: true,
            max_matches: 32,
            scope: None,
            excludes: Vec::new(),
            respect_ignore: true,
            is_regex: false,
            whole_word: false,
            includes: Vec::new(),
        }),
        &mut generation,
    );
    let results = timeout(Duration::from_secs(8), async {
        loop {
            files.reconcile(&mut client);
            let screen = files.panel_screen();
            if matches!(screen.content, FilesScreen::Editor(current, ref editor)
                if current == id && editor.dirty && editor.text.as_deref() == Some("unsaved\n"))
                && let Some(sidebar) = screen.sidebar
                && let Some(results) = &sidebar.search
                && !results.pending
            {
                assert_eq!(sidebar.page.as_ref(), Some(&listing));
                return results.matches.clone();
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("Content search finishes while the exact Editor keeps the draft");
    assert_eq!(results.len(), 1);
    assert_eq!(file_path_label(&results[0].path), "other.txt");
    assert_eq!(
        fs::read(workspace.paths.workspace().join("open.txt")).unwrap(),
        b"base\n"
    );
    workspace.stop(client).await;
}

#[tokio::test]
async fn two_files_views_share_one_draft_and_observe_the_same_save() {
    let workspace = Workspace::start(&[("notes.txt", b"base\n")]).await;
    let (mut client, mut left) = workspace.open(true).await;
    let mut right = FilesSession::new(FilesView::new(2));
    right.reconcile(&mut client);
    right.open(&mut client);
    advance(&mut right, &mut client, |view| {
        view.page.is_some() && !view.listing_pending
    })
    .await;

    let path = FilePath::UnixBytes(b"notes.txt".to_vec());
    let mut generation = 0;
    for session in [&mut left, &mut right] {
        session.browse_action(
            &mut client,
            FilesAction::OpenFile(path.clone()),
            &mut generation,
        );
    }
    let (left_id, left_view, right_id, _) =
        shared_editor_text(&mut client, &mut left, &mut right, "base\n", false).await;
    assert_ne!(left_id, right_id);
    left.draft(
        left_id,
        &EditorDraftInput {
            revision: 1,
            basis: left_view.draft_basis.clone().unwrap(),
            text: Some("first\n".into()),
            base: Arc::default(),
            save: None,
        },
    );
    let (_, _, _, right_view) =
        shared_editor_text(&mut client, &mut left, &mut right, "first\n", true).await;
    right.draft(
        right_id,
        &EditorDraftInput {
            revision: 1,
            basis: right_view.draft_basis.clone().unwrap(),
            text: Some("first\nsecond\n".into()),
            base: Arc::default(),
            save: None,
        },
    );
    let (_, _, _, right_view) =
        shared_editor_text(&mut client, &mut left, &mut right, "first\nsecond\n", true).await;
    let file = workspace.paths.workspace().join("notes.txt");
    assert_eq!(fs::read_to_string(&file).unwrap(), "base\n");
    let save = right_view
        .observe_save(1, Arc::from("first\nsecond\n"))
        .unwrap();
    right.editor_action(
        &mut client,
        right_id,
        EditorAction::Save(save),
        &mut generation,
    );
    shared_editor_text(&mut client, &mut left, &mut right, "first\nsecond\n", false).await;
    assert_eq!(fs::read_to_string(file).unwrap(), "first\nsecond\n");
    workspace.stop(client).await;
}

async fn shared_editor_text(
    client: &mut LocalReconnectSession,
    left: &mut FilesSession,
    right: &mut FilesSession,
    text: &str,
    dirty: bool,
) -> (u64, Arc<EditorSnapshot>, u64, Arc<EditorSnapshot>) {
    let shown = |view: &FilesSession| match view.screen() {
        FilesScreen::Editor(id, snapshot)
            if snapshot.text.as_deref() == Some(text)
                && snapshot.dirty == dirty
                && !snapshot.busy
                && snapshot.draft_basis.is_some() =>
        {
            Some((id, snapshot))
        }
        _ => None,
    };
    timeout(Duration::from_secs(8), async {
        loop {
            left.reconcile(client);
            right.reconcile(client);
            if let (Some((left_id, left)), Some((right_id, right))) = (shown(left), shown(right)) {
                return (left_id, left, right_id, right);
            }
            let retry = left.retry_deadline().into_iter().chain(right.retry_deadline()).min();
            tokio::select! {
                result = client.step() => { result.unwrap(); }
                () = tokio::time::sleep_until(retry.unwrap_or_else(Instant::now)), if retry.is_some() => {}
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        let state = |view: &FilesSession| match view.screen() {
            FilesScreen::Editor(_, snapshot) => format!(
                "text={:?}, dirty={}, busy={}, error={:?}",
                snapshot.text, snapshot.dirty, snapshot.busy, snapshot.error
            ),
            _ => "Editor is not open".into(),
        };
        panic!("expected both Editors to show {text:?}, dirty={dirty}. Left: {}. Right: {}", state(left), state(right));
    })
}

#[tokio::test]
async fn starting_a_second_search_discards_visible_rows_and_marks_it_pending() {
    let workspace =
        Workspace::start(&[("original.txt", b"first"), ("replacement.txt", b"second")]).await;
    let (mut client, mut files) = workspace.open(false).await;
    let search = |query: &str| {
        FilesAction::Search(Search {
            query: query.into(),
            mode: SearchMode::Path,
            case_sensitive: true,
            max_matches: 8,
            scope: None,
            excludes: Vec::new(),
            respect_ignore: true,
            is_regex: false,
            whole_word: false,
            includes: Vec::new(),
        })
    };
    let mut generation = 0;
    files.browse_action(&mut client, search("original"), &mut generation);
    let initial = advance(&mut files, &mut client, |view| {
        view.search.as_ref().is_some_and(|search| !search.pending)
    })
    .await;
    let initial = initial.search.as_ref().unwrap();
    assert_eq!(
        initial
            .matches
            .iter()
            .map(|row| &row.path)
            .collect::<Vec<_>>(),
        [&FilePath::UnixBytes(b"original.txt".to_vec())]
    );

    files.browse_action(&mut client, search("replacement"), &mut generation);
    let FilesScreen::Browse(view) = files.screen() else {
        panic!("starting a new query must preserve the Files pane");
    };
    let pending = view.search.as_ref().unwrap();
    assert!(pending.pending);
    assert!(pending.id.is_some());
    assert_ne!(pending.id, initial.id);
    assert!(pending.matches.is_empty());
    assert!(pending.error.is_none());
    assert!(!pending.truncated);
    let finished = advance(&mut files, &mut client, |view| {
        view.search.as_ref().is_some_and(|search| !search.pending)
    })
    .await;
    let finished = finished.search.as_ref().unwrap();
    assert_eq!(finished.id, pending.id);
    assert_eq!(
        finished
            .matches
            .iter()
            .map(|row| &row.path)
            .collect::<Vec<_>>(),
        [&FilePath::UnixBytes(b"replacement.txt".to_vec())]
    );
    workspace.stop(client).await;
}

#[tokio::test]
async fn search_pages_append_new_files_and_preserve_the_visible_prefix() {
    let names = (0..20)
        .map(|index| format!("match-{index:02}.txt"))
        .collect::<Vec<_>>();
    let entries = names
        .iter()
        .map(|name| (name.as_str(), b"sample".as_slice()))
        .collect::<Vec<_>>();
    let workspace = Workspace::start(&entries).await;
    let (mut client, mut files) = workspace.open(false).await;
    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::Search(Search {
            query: "match-".into(),
            mode: SearchMode::Path,
            case_sensitive: true,
            max_matches: 32,
            scope: None,
            excludes: Vec::new(),
            respect_ignore: true,
            is_regex: false,
            whole_word: false,
            includes: Vec::new(),
        }),
        &mut generation,
    );
    let first = advance(&mut files, &mut client, |view| {
        view.search
            .as_ref()
            .is_some_and(|search| search.pending && !search.matches.is_empty())
    })
    .await;
    let first = first.search.as_ref().unwrap();
    let finished = advance(&mut files, &mut client, |view| {
        view.search.as_ref().is_some_and(|search| !search.pending)
    })
    .await;
    let finished = finished.search.as_ref().unwrap();
    workspace.stop(client).await;

    assert_eq!(finished.id, first.id);
    assert!(finished.error.is_none());
    assert!(finished.matches.starts_with(&first.matches));
    assert!(finished.matches.len() > first.matches.len());
    let mut paths = finished
        .matches
        .iter()
        .map(|item| item.path.clone())
        .collect::<Vec<_>>();
    paths.sort_unstable();
    assert_eq!(
        paths,
        names
            .iter()
            .map(|name| FilePath::UnixBytes(name.as_bytes().to_vec()))
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn later_search_pages_keep_the_first_result_for_an_existing_file() {
    let repeated_path = FilePath::UnixBytes(b"repeated.txt".to_vec());
    let unique_path = FilePath::UnixBytes(b"unique.txt".to_vec());
    let repeated = "prefix needle\n".repeat(16);
    let workspace = Workspace::start(&[
        ("repeated.txt", repeated.as_bytes()),
        ("unique.txt", b"needle\n"),
    ])
    .await;
    let (mut client, mut files) = workspace.open(true).await;
    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::Search(Search {
            query: "needle".into(),
            mode: SearchMode::Content,
            case_sensitive: true,
            max_matches: 32,
            scope: None,
            excludes: Vec::new(),
            respect_ignore: true,
            is_regex: false,
            whole_word: false,
            includes: Vec::new(),
        }),
        &mut generation,
    );
    let first = advance(&mut files, &mut client, |view| {
        view.search.as_ref().is_some_and(|search| {
            search.pending && search.matches.iter().any(|item| item.path == repeated_path)
        })
    })
    .await;
    let first = first.search.as_ref().unwrap();
    let original = first
        .matches
        .iter()
        .find(|item| item.path == repeated_path)
        .unwrap();
    let content = original.content.as_ref().unwrap();
    assert_eq!(
        (content.line, content.match_start, content.match_end),
        (1, 7, 13)
    );
    let finished = advance(&mut files, &mut client, |view| {
        view.search.as_ref().is_some_and(|search| !search.pending)
    })
    .await;
    let finished = finished.search.as_ref().unwrap();
    workspace.stop(client).await;

    assert_eq!(finished.id, first.id);
    assert!(finished.error.is_none());
    let retained = finished
        .matches
        .iter()
        .filter(|item| item.path == repeated_path)
        .collect::<Vec<_>>();
    assert_eq!(retained.first(), Some(&original));
    assert_eq!(retained.len(), 16);

    let groups = SearchDismissals::<()>::default().groups(&finished.matches);
    assert_eq!(groups.len(), 2);
    let repeated = groups
        .iter()
        .find(|group| group.path == repeated_path)
        .unwrap();
    let unique = groups
        .iter()
        .find(|group| group.path == unique_path)
        .unwrap();
    assert_eq!((repeated.count, unique.count), (16, 1));
    assert_eq!(unique.lines.len(), 1);
    assert_eq!(unique.lines[0].line, 1);
    assert_eq!(
        repeated
            .lines
            .iter()
            .map(|line| line.line)
            .collect::<Vec<_>>(),
        (1..=16).collect::<Vec<_>>()
    );
    for line in &repeated.lines {
        let hit = &finished.matches[line.first];
        assert_eq!(hit.path, repeated_path);
        let content = hit.content.as_ref().unwrap();
        assert_eq!(
            (content.line, content.match_start, content.match_end),
            (line.line, 7, 13)
        );
    }
}

#[tokio::test]
#[ignore = "gap: files-drop-collision-free-name"]
async fn importing_a_conflicting_drop_preserves_both_files_with_free_name() {
    let workspace = Workspace::start(&[("note.txt", b"old")]).await;
    let dropped = workspace.fixture.root().join("note.txt");
    fs::write(&dropped, b"new").unwrap();
    let spare = workspace.fixture.root().join("spare.txt");
    fs::write(&spare, b"control").unwrap();
    let (mut client, mut files) = workspace.open(false).await;
    let FilesScreen::Browse(view) = files.screen() else {
        panic!("expected the source page before an OS file drop");
    };
    let observed = view.page.as_ref().unwrap();
    let missing = timeout(
        Duration::from_secs(8),
        files.import_dropped_files(&mut client, file("."), observed, vec![dropped, spare]),
    )
    .await
    .expect("import must finish");
    let original = fs::read(workspace.paths.workspace().join("note.txt")).unwrap();
    let copy = fs::read(workspace.paths.workspace().join("note (2).txt"));
    let control = fs::read(workspace.paths.workspace().join("spare.txt"));
    workspace.stop(client).await;

    assert_eq!(original, b"old", "the drop overwrote the source");
    assert_eq!(
        control.unwrap_or_else(|error| panic!(
            "the unoccupied name must import: {error}. {missing:?}"
        )),
        b"control",
    );
    assert_eq!(
        missing, None,
        "the drop must allocate a free name after a collision",
    );
    assert_eq!(copy.expect("the suffixed file must exist"), b"new");
}

#[tokio::test]
#[ignore = "gap: files-paste-same-workspace-free-name"]
async fn same_workspace_paste_in_the_source_folder_keeps_original_and_copy() {
    let workspace = Workspace::start(&[("a.ts", b"original")]).await;
    let (mut client, mut files) = workspace.open(false).await;
    let FilesScreen::Browse(view) = files.screen() else {
        panic!("expected the source page before copying");
    };
    let page = view.page.as_ref().unwrap();
    let selected = page
        .entries
        .iter()
        .find(|entry| entry.name == FilePath::UnixBytes(b"a.ts".to_vec()))
        .unwrap();
    let owner = DesktopWorkspace::Local(workspace.paths.workspace().to_owned());
    let mut clipboard = FileClipboard::default();
    let missing = timeout(Duration::from_secs(8), async {
        files
            .copy_files(
                &mut client,
                &owner,
                &file("."),
                vec![selected.name.clone()],
                page,
                &mut clipboard,
            )
            .await;
        files
            .paste_files(
                &mut client,
                &owner,
                file("."),
                page,
                clipboard.revision,
                &mut clipboard,
            )
            .await
    })
    .await
    .expect("copy and paste must finish");
    let original = fs::read(workspace.paths.workspace().join("a.ts")).unwrap();
    let copied = fs::read(workspace.paths.workspace().join("a copy.ts"));
    workspace.stop(client).await;

    assert_eq!(original, b"original");
    assert_eq!(
        missing, None,
        "same-workspace paste must publish a new file"
    );
    assert_eq!(copied.expect("the free copy name must exist"), original);
}

#[tokio::test]
async fn opening_the_second_search_result_uses_its_own_file_and_line() {
    let alpha = ("alpha.ts", "\n\nexport const registerSearchHandlers = 1;\n");
    let beta = (
        "beta.ts",
        "\n\n\n\nexport const registerSearchHandlers = 2;\n",
    );
    let workspace =
        Workspace::start(&[(alpha.0, alpha.1.as_bytes()), (beta.0, beta.1.as_bytes())]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::Search(Search {
            query: "registerSearchHandlers".into(),
            mode: SearchMode::Content,
            case_sensitive: true,
            max_matches: 8,
            scope: None,
            excludes: Vec::new(),
            respect_ignore: true,
            is_regex: false,
            whole_word: false,
            includes: Vec::new(),
        }),
        &mut generation,
    );
    let shown = advance(&mut files, &mut client, |view| {
        view.search.as_ref().is_some_and(|search| !search.pending)
    })
    .await;
    let search = shown.search.as_ref().unwrap();
    assert_eq!(search.error, None);
    let [first, selected] = search.matches.as_slice() else {
        panic!("expected exactly two live search results");
    };
    assert_ne!(first.path, selected.path);
    let (name, source, line) = if selected.path == FilePath::UnixBytes(alpha.0.as_bytes().to_vec())
    {
        (alpha.0, alpha.1, 3)
    } else {
        assert_eq!(
            selected.path,
            FilePath::UnixBytes(beta.0.as_bytes().to_vec())
        );
        (beta.0, beta.1, 5)
    };
    assert_eq!(selected.content.as_ref().unwrap().line, line);

    files.browse_action(
        &mut client,
        FilesAction::OpenSearchMatch {
            search: search.id.unwrap(),
            index: 1,
        },
        &mut generation,
    );
    let editor = timeout(Duration::from_secs(8), async {
        loop {
            if let FilesScreen::Editor(_, editor) = files.screen()
                && editor.text.is_some()
            {
                break editor;
            }
            client.step().await.unwrap();
            files.reconcile(&mut client);
        }
    })
    .await
    .expect("the selected Files result did not load");
    workspace.stop(client).await;

    assert_eq!(editor.title, name);
    assert_eq!(editor.text.as_deref(), Some(source));
    assert_eq!(editor.line, Some(line));
    assert_eq!(editor.initial_file_cursor().unwrap().line, line - 1);
}

#[tokio::test]
async fn opening_a_content_match_places_cursor_at_the_matching_line_and_column() {
    let source = format!(
        "value on a different line\n{}const value = 1\n",
        "\n".repeat(40)
    );
    let workspace = Workspace::start(&[("index.ts", source.as_bytes())]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let layout = client
        .session()
        .core()
        .projection()
        .unwrap()
        .confirmed()
        .document
        .clone();
    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::Search(Search {
            query: "value".into(),
            mode: SearchMode::Content,
            case_sensitive: true,
            max_matches: 8,
            scope: None,
            excludes: Vec::new(),
            respect_ignore: true,
            is_regex: false,
            whole_word: false,
            includes: Vec::new(),
        }),
        &mut generation,
    );
    let shown = advance(&mut files, &mut client, |view| {
        view.search.as_ref().is_some_and(|search| !search.pending)
    })
    .await;
    let shown = shown.search.as_ref().unwrap();
    let [first, match_row] = shown.matches.as_slice() else {
        panic!("the search must return both matching lines");
    };
    assert_eq!(first.content.as_ref().unwrap().line, 1);
    assert_eq!(match_row.path, FilePath::UnixBytes(b"index.ts".to_vec()));
    let content = match_row.content.as_ref().unwrap();
    assert_eq!(content.line, 42);
    assert_eq!(u32::from(content.match_start) + content.snippet_start, 6);
    files.browse_action(
        &mut client,
        FilesAction::OpenSearchMatch {
            search: shown.id.unwrap(),
            index: 1,
        },
        &mut generation,
    );
    let editor = timeout(Duration::from_secs(8), async {
        loop {
            if let FilesScreen::Editor(1, editor) = files.screen()
                && editor.text.is_some()
            {
                break editor;
            }
            client.step().await.unwrap();
            files.reconcile(&mut client);
        }
    })
    .await
    .expect("the selected search row must open a buffer in the containing Files session");
    assert_eq!(editor.title, "index.ts");
    assert_eq!(editor.text.as_deref(), Some(source.as_str()));
    let cursor = editor
        .initial_file_cursor()
        .expect("the opened editor must position its cursor");
    assert_eq!(cursor.line, 41, "the selected result is on line 42");
    assert_eq!(cursor.character, 6, "the selected match starts on column 7");
    let projection = client.session().core().projection().unwrap();
    assert_eq!(
        projection.visible(),
        &layout,
        "the Files session must open its own editor without a layout edit"
    );
    workspace.stop(client).await;
}

#[tokio::test]
async fn opening_files_lists_the_workspace_root_without_an_error() {
    let workspace = Workspace::start(&[("readme.md", b"hi")]).await;
    let (client, files) = workspace.open(false).await;
    let FilesScreen::Browse(view) = files.screen() else {
        panic!("the workspace root must open in the Files tree");
    };
    assert_eq!(view.directory, file("."));
    assert!(!view.listing_pending);
    assert_eq!(view.listing_error, None);
    let page = view
        .folder_page(&file("."))
        .expect("the root listing completed");
    let [entry] = page.entries.as_slice() else {
        panic!(
            "the root must list exactly the fixture file: {:?}",
            page.entries
        );
    };
    assert_eq!(entry.name, FilePath::UnixBytes(b"readme.md".to_vec()));
    assert_eq!(entry.kind, FileEntryKind::File);
    assert!(page.complete);
    workspace.stop(client).await;
}

#[tokio::test]
async fn file_listing_failure_is_visible_and_retry_recovers_the_same_directory() {
    let workspace = Workspace::start(&[("original.txt", b"first")]).await;
    let (mut client, mut files) = workspace.open(false).await;
    let root = workspace.paths.workspace();
    let moved = workspace.fixture.root().join("moved");
    fs::rename(root, &moved).unwrap();
    let mut generation = 0;
    files.browse_action(&mut client, FilesAction::Refresh, &mut generation);
    let failed = advance(&mut files, &mut client, |view| {
        view.listing_error.is_some() && !view.listing_pending
    })
    .await;
    assert!(
        failed.page.is_none(),
        "read failure must not look like an empty listing"
    );
    assert_eq!(failed.directory, file("."));
    assert!(failed.folder_page(&failed.directory).is_none());
    assert!(
        failed
            .listing_error
            .as_deref()
            .is_some_and(|error| error.starts_with("Could not list this folder")),
        "the Files view must receive the listing error: {:?}",
        failed.listing_error
    );

    fs::rename(&moved, root).unwrap();
    fs::write(root.join("recovered.txt"), b"second").unwrap();
    files.browse_action(&mut client, FilesAction::Refresh, &mut generation);
    let recovered = advance(&mut files, &mut client, |view| {
        !view.listing_pending
            && view.page.as_ref().is_some_and(|page| {
                page.entries
                    .iter()
                    .any(|entry| entry.name == FilePath::UnixBytes(b"recovered.txt".to_vec()))
            })
    })
    .await;
    assert_eq!(recovered.directory, failed.directory);
    assert!(recovered.listing_error.is_none());
    assert_eq!(
        recovered.entry_parent(
            &FilePath::UnixBytes(b"recovered.txt".to_vec()),
            FileEntryKind::File
        ),
        Some(file("."))
    );
    workspace.stop(client).await;
}

#[tokio::test]
#[ignore = "gap: files-tree-warm-expansion-across-workspaces"]
async fn returning_to_a_workspace_shows_its_own_warm_expansion_during_revalidation() {
    let first = Workspace::start(&[("src/warm.txt", b"first")]).await;
    let second = Workspace::start(&[("other.txt", b"second")]).await;
    let (mut client, mut files) = first.open(false).await;
    let src = FilePath::UnixBytes(b"src".to_vec());
    let warm_file = FilePath::UnixBytes(b"warm.txt".to_vec());
    let has_warm_row = |view: &FilesSnapshot| {
        view.is_expanded(&src)
            && view
                .folder_page(&src)
                .is_some_and(|page| page.entries.iter().any(|entry| entry.name == warm_file))
    };
    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::Expand(src.clone()),
        &mut generation,
    );
    advance(&mut files, &mut client, has_warm_row).await;
    assert!(files.leave_workspace(&mut client).await);

    let (second_client, second_files) = second.open(false).await;
    let FilesScreen::Browse(second_view) = second_files.screen() else {
        panic!("the other workspace must open its own Files tree");
    };
    assert!(!has_warm_row(&second_view));
    assert!(
        second_view
            .page
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .any(|entry| { entry.name == FilePath::UnixBytes(b"other.txt".to_vec()) })
    );

    files.open(&mut client);
    let FilesScreen::Browse(reopened) = files.screen() else {
        panic!("returning to the first workspace must reopen its Files tree");
    };
    assert!(
        reopened.listing_pending,
        "reopen must revalidate the cached tree"
    );
    let warm_during_revalidation = has_warm_row(&reopened);
    first.stop(client).await;
    second.stop(second_client).await;

    assert!(
        warm_during_revalidation,
        "the first workspace must show its expanded cached row before the new listing arrives",
    );
}

#[tokio::test]
async fn option_drag_copies_within_the_same_workspace_and_keeps_the_source() {
    let workspace = Workspace::start(&[("a.txt", b"copy"), ("inbox/.keep", b"keep")]).await;
    let (mut client, mut files) = workspace.open(false).await;
    let FilesScreen::Browse(root) = files.screen() else {
        unreachable!()
    };
    let page = root.page.as_ref().unwrap();
    let workspace_id = DesktopWorkspace::Local(workspace.paths.workspace().to_owned());
    let inbox = FilePath::UnixBytes(b"inbox".to_vec());
    let transfer = FilesDragTransfer::default();
    files
        .capture_drag(
            &mut client,
            &workspace_id,
            &file("."),
            vec![FilePath::UnixBytes(b"a.txt".to_vec())],
            page,
            transfer.clone(),
        )
        .await;
    assert_eq!(
        files
            .copy_dropped(
                &mut client,
                &workspace_id,
                inbox.clone(),
                page,
                transfer.clone(),
                false
            )
            .await,
        None
    );
    assert!(!workspace.paths.workspace().join("inbox/a.txt").exists());
    assert_eq!(
        files
            .copy_dropped(&mut client, &workspace_id, inbox, page, transfer, true)
            .await,
        None
    );
    let root = workspace.paths.workspace();
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"copy");
    assert_eq!(fs::read(root.join("inbox/a.txt")).unwrap(), b"copy");
    workspace.stop(client).await;
}

#[tokio::test]
async fn cross_workspace_drag_copies_once_without_changing_the_clipboard_or_source() {
    let from =
        Workspace::start(&[("drag.bin", b"\0private\xff"), ("clip.txt", b"clipboard")]).await;
    let to = Workspace::start(&[("inbox/.keep", b"keep"), ("other/.keep", b"keep")]).await;
    let (mut source, mut source_files) = from.open(false).await;
    let (mut target, mut target_files) = to.open(false).await;
    let FilesScreen::Browse(source_snapshot) = source_files.screen() else {
        unreachable!()
    };
    let FilesScreen::Browse(target_snapshot) = target_files.screen() else {
        unreachable!()
    };
    let source_page = source_snapshot.page.as_ref().unwrap();
    let target_page = target_snapshot.page.as_ref().unwrap();
    let source_workspace = DesktopWorkspace::Local(from.paths.workspace().to_owned());
    let target_workspace = DesktopWorkspace::Local(to.paths.workspace().to_owned());
    let name = |name: &str| FilePath::UnixBytes(name.as_bytes().to_vec());
    let mut clipboard = FileClipboard::default();
    source_files
        .copy_files(
            &mut source,
            &source_workspace,
            &file("."),
            vec![name("clip.txt")],
            source_page,
            &mut clipboard,
        )
        .await;
    let transfer = FilesDragTransfer::default();
    let (copied, ()) = tokio::join!(
        target_files.copy_dropped(
            &mut target,
            &target_workspace,
            name("inbox"),
            target_page,
            transfer.clone(),
            false,
        ),
        async {
            tokio::task::yield_now().await;
            source_files
                .capture_drag(
                    &mut source,
                    &source_workspace,
                    &file("."),
                    vec![name("drag.bin")],
                    source_page,
                    transfer.clone(),
                )
                .await;
        },
    );
    assert_eq!(copied, None);
    let refreshed = advance(&mut target_files, &mut target, |tree| {
        tree.page
            .as_ref()
            .is_some_and(|page| !Arc::ptr_eq(page, target_page))
    })
    .await;
    assert_eq!(
        target_files
            .copy_dropped(
                &mut target,
                &target_workspace,
                name("other"),
                refreshed.page.as_ref().unwrap(),
                transfer,
                false,
            )
            .await,
        None
    );
    assert_eq!(clipboard.revision, 1);
    assert_eq!(
        clipboard
            .available_in(&target_workspace, target_files.epoch.as_ref())
            .unwrap()
            .files,
        [(name("clip.txt"), b"clipboard".to_vec())]
    );
    assert_eq!(
        fs::read(from.paths.workspace().join("drag.bin")).unwrap(),
        b"\0private\xff"
    );
    assert_eq!(
        fs::read(to.paths.workspace().join("inbox/drag.bin")).unwrap(),
        b"\0private\xff"
    );
    assert!(!to.paths.workspace().join("other/drag.bin").exists());

    // Files that could not all be read, and files that only partly fit.
    let unread = FilesDragTransfer::default();
    unread.0.send_replace(DragCapture::Failed);
    let partly = FilesDragTransfer::default();
    partly.0.send_replace(DragCapture::Ready(CopiedFiles {
        workspace: source_workspace.clone(),
        epoch: source_files.epoch.clone().unwrap(),
        files: ["first.txt", "drag.bin", "last.txt"]
            .map(|file| (name(file), b"new".to_vec()))
            .into(),
    }));
    let mut reported = Vec::new();
    for transfer in [unread, partly] {
        let page = advance(&mut target_files, &mut target, |tree| tree.page.is_some())
            .await
            .page
            .clone()
            .unwrap();
        let missing = target_files
            .copy_dropped(
                &mut target,
                &target_workspace,
                name("inbox"),
                &page,
                transfer,
                false,
            )
            .await;
        reported.push(missing.unwrap());
    }
    assert_eq!(
        reported[0],
        "Could not read the dragged files. Nothing was copied."
    );
    assert!(
        reported[1].starts_with("Could not copy 2 of 3 files: drag.bin, last.txt. "),
        "{}",
        reported[1]
    );
    let inbox = to.paths.workspace().join("inbox");
    assert_eq!(fs::read(inbox.join("first.txt")).unwrap(), b"new");
    assert_eq!(fs::read(inbox.join("drag.bin")).unwrap(), b"\0private\xff");
    from.stop(source).await;
    to.stop(target).await;
}

#[tokio::test]
#[ignore = "gap: files-cross-workspace-recursive-copy"]
async fn workspace_copy_preserves_nested_and_empty_folders_with_binary_bytes() {
    let binary: Vec<_> = (0..600 * 1024).map(|index| (index % 251) as u8).collect();
    let from = Workspace::start(&[("pkg/nested/x.txt", b"x"), ("image.bin", &binary)]).await;
    let to = Workspace::start(&[]).await;
    fs::create_dir(from.paths.workspace().join("pkg/empty")).unwrap();

    let (mut source, mut source_files) = from.open(false).await;
    let (mut target, mut target_files) = to.open(false).await;
    let FilesScreen::Browse(source_view) = source_files.screen() else {
        panic!("source folder must have a current listing");
    };
    let FilesScreen::Browse(target_view) = target_files.screen() else {
        panic!("destination folder must have a current listing");
    };
    let source_page = source_view.page.as_ref().unwrap();
    let target_page = target_view.page.as_ref().unwrap();
    let selected: Vec<_> = source_page
        .entries
        .iter()
        .filter(|entry| {
            entry.name == FilePath::UnixBytes(b"pkg".to_vec())
                || entry.name == FilePath::UnixBytes(b"image.bin".to_vec())
        })
        .map(|entry| entry.name.clone())
        .collect();
    assert_eq!(selected.len(), 2);

    let source_workspace = DesktopWorkspace::Local(from.paths.workspace().to_owned());
    let target_workspace = DesktopWorkspace::Local(to.paths.workspace().to_owned());
    let mut clipboard = FileClipboard::default();
    let missing = timeout(Duration::from_secs(8), async {
        source_files
            .copy_files(
                &mut source,
                &source_workspace,
                &file("."),
                selected,
                source_page,
                &mut clipboard,
            )
            .await;
        target_files
            .paste_files(
                &mut target,
                &target_workspace,
                file("."),
                target_page,
                clipboard.revision,
                &mut clipboard,
            )
            .await
    })
    .await
    .expect("copy and paste must finish");

    let target_root = to.paths.workspace();
    let copied_nested = fs::read(target_root.join("pkg/nested/x.txt"));
    let copied_empty = target_root.join("pkg/empty").is_dir();
    let copied_binary = fs::read(target_root.join("image.bin"));
    assert_eq!(
        fs::read(from.paths.workspace().join("pkg/nested/x.txt")).unwrap(),
        b"x"
    );
    assert_eq!(
        fs::read(from.paths.workspace().join("image.bin")).unwrap(),
        binary
    );
    from.stop(source).await;
    to.stop(target).await;

    assert_eq!(
        missing, None,
        "directory and binary must both be eligible for cross-workspace copy"
    );
    assert_eq!(copied_nested.unwrap(), b"x");
    assert!(
        copied_empty,
        "empty directories must survive a recursive copy"
    );
    assert_eq!(copied_binary.unwrap(), binary);
}

#[tokio::test]
async fn unavailable_source_cannot_publish_a_copy_in_another_workspace() {
    let mut origin = Workspace::start(&[("x", b"private source")]).await;
    let destination = Workspace::start(&[]).await;
    let (mut source, mut from) = origin.open(false).await;
    let (mut target, mut to) = destination.open(false).await;
    let FilesScreen::Browse(source_view) = from.screen() else {
        panic!("source listing must be visible");
    };
    let FilesScreen::Browse(destination_view) = to.screen() else {
        panic!("destination listing must be visible");
    };
    let source_page = source_view.page.as_ref().unwrap();
    let destination_page = destination_view.page.as_ref().unwrap();
    let selected = source_page
        .entries
        .iter()
        .find(|entry| entry.name == FilePath::UnixBytes(b"x".to_vec()))
        .unwrap()
        .name
        .clone();
    assert_eq!(
        source.capture_workspace_file(file("x")).await.unwrap(),
        b"private source"
    );
    let source_owner = DesktopWorkspace::Local(origin.paths.workspace().to_owned());
    let target_owner = DesktopWorkspace::Local(destination.paths.workspace().to_owned());
    assert_eq!(
        fs::read_dir(destination.paths.workspace()).unwrap().count(),
        0
    );
    let pid = Pid::from_raw(origin.runtime.id().try_into().unwrap()).unwrap();
    kill_process(pid, Signal::TERM).unwrap();
    assert!(
        timeout(Duration::from_secs(8), origin.runtime.wait())
            .await
            .expect("source runtime did not stop")
            .unwrap()
            .success()
    );

    let mut clipboard = FileClipboard::default();
    let missing = timeout(Duration::from_secs(8), async {
        from.copy_files(
            &mut source,
            &source_owner,
            &file("."),
            vec![selected],
            source_page,
            &mut clipboard,
        )
        .await;
        to.paste_files(
            &mut target,
            &target_owner,
            file("."),
            destination_page,
            clipboard.revision,
            &mut clipboard,
        )
        .await
    })
    .await
    .expect("an unreachable source must fail without holding the target open");
    assert_eq!(clipboard.revision, 0);
    assert!(clipboard.copied.is_none());
    assert_eq!(missing, None);
    assert_eq!(
        fs::read_dir(destination.paths.workspace()).unwrap().count(),
        0,
        "the destination must contain neither the file nor a staging directory"
    );
    assert_eq!(
        fs::read(origin.paths.workspace().join("x")).unwrap(),
        b"private source"
    );
    source.stop();
    destination.stop(target).await;
}

#[tokio::test]
#[ignore = "gap: files-cross-workspace-duplicate-reference-names"]
async fn pasting_same_named_references_keeps_a_distinct_copy_of_each_file() {
    let source_workspace = Workspace::start(&[("one/x.ts", b"1"), ("two/x.ts", b"2")]).await;
    let target_workspace = Workspace::start(&[]).await;
    let (mut source, _) = source_workspace.open(false).await;
    let (mut target, mut files) = target_workspace.open(false).await;
    let FilesScreen::Browse(target_view) = files.screen() else {
        panic!("the destination must have a current listing");
    };
    let page = target_view.page.as_ref().unwrap();
    let source_owner = DesktopWorkspace::Local(source_workspace.paths.workspace().to_owned());
    let target_owner = DesktopWorkspace::Local(target_workspace.paths.workspace().to_owned());
    let epoch = connected_epoch(&source).unwrap().clone();
    let mut clipboard = FileClipboard::default();

    let missing = timeout(Duration::from_secs(8), async {
        let mut captured_refs = Vec::new();
        for relative in ["one/x.ts", "two/x.ts"] {
            let bytes = source.capture_workspace_file(file(relative)).await.unwrap();
            captured_refs.push((file("x.ts"), bytes));
        }
        assert_eq!(captured_refs[0].1, b"1");
        assert_eq!(captured_refs[1].1, b"2");
        clipboard.revision = 1;
        clipboard.copied = Some(CopiedFiles {
            workspace: source_owner,
            epoch,
            files: captured_refs,
        });
        files
            .paste_files(
                &mut target,
                &target_owner,
                file("."),
                page,
                1,
                &mut clipboard,
            )
            .await
    })
    .await
    .expect("copying the two references must finish");
    let mut published = fs::read_dir(target_workspace.paths.workspace())
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.unwrap();
            entry
                .file_type()
                .unwrap()
                .is_file()
                .then(|| fs::read(entry.path()).unwrap())
        })
        .collect::<Vec<_>>();
    published.sort();
    source_workspace.stop(source).await;
    target_workspace.stop(target).await;

    assert!(
        published.iter().any(|bytes| bytes == b"1"),
        "the first reference must successfully publish into the selected folder",
    );
    assert_eq!(
        missing, None,
        "the second reference must get its own destination name"
    );
    assert_eq!(published, [b"1".to_vec(), b"2".to_vec()]);
}

#[tokio::test]
#[ignore = "gap: files-copy-paste-into-folder-in-same-workspace"]
async fn same_workspace_clipboard_copies_to_the_open_folder_without_moving_source() {
    let workspace = Workspace::start(&[("a.ts", b"copy"), ("dir/keep.txt", b"keep")]).await;
    let (mut client, mut files) = workspace.open(false).await;
    let FilesScreen::Browse(root) = files.screen() else {
        panic!("source tree must be open");
    };
    let root_page = root.page.as_ref().unwrap();
    let name = FilePath::UnixBytes(b"a.ts".to_vec());
    let directory = FilePath::UnixBytes(b"dir".to_vec());
    let owner = DesktopWorkspace::Local(workspace.paths.workspace().to_owned());
    let mut clipboard = FileClipboard::default();

    let missing = timeout(Duration::from_secs(8), async {
        files
            .copy_files(
                &mut client,
                &owner,
                &file("."),
                vec![name],
                root_page,
                &mut clipboard,
            )
            .await;
        assert!(
            clipboard.copied.is_some(),
            "the file row must copy to the workspace clipboard"
        );
        let mut generation = 0;
        files.browse_action(
            &mut client,
            FilesAction::Expand(directory.clone()),
            &mut generation,
        );
        let target = advance(&mut files, &mut client, |view| {
            view.directory == directory
                && view.page.as_ref().is_some_and(|page| {
                    page.entries
                        .iter()
                        .any(|entry| entry.name == FilePath::UnixBytes(b"keep.txt".to_vec()))
                })
                && !view.listing_pending
        })
        .await;
        files
            .paste_files(
                &mut client,
                &owner,
                directory,
                target.page.as_ref().unwrap(),
                clipboard.revision,
                &mut clipboard,
            )
            .await
    })
    .await
    .expect("copying to the listed folder must finish");

    let target_copy = fs::read(workspace.paths.workspace().join("dir/a.ts"));
    let source = fs::read(workspace.paths.workspace().join("a.ts")).unwrap();
    workspace.stop(client).await;

    assert_eq!(source, b"copy");
    assert_eq!(
        missing, None,
        "same-workspace paste must publish under the displayed destination"
    );
    assert_eq!(target_copy.unwrap(), source);
}

#[tokio::test]
async fn expanded_folder_rereads_its_changed_entries_while_retaining_other_tree_pages() {
    let source_names: Vec<_> = (0..1000).map(|index| format!("a/{index:04}.ts")).collect();
    let mut fixtures: Vec<(&str, &[u8])> = source_names
        .iter()
        .map(|name| (name.as_str(), b"old".as_slice()))
        .collect();
    fixtures.push(("b/keep.ts", b"keep"));
    let workspace = Workspace::start(&fixtures).await;
    let (mut client, mut files) = workspace.open(false).await;
    let a = FilePath::UnixBytes(b"a".to_vec());
    let b = FilePath::UnixBytes(b"b".to_vec());
    let mut generation = 0;
    for directory in [&b, &a] {
        files.browse_action(
            &mut client,
            FilesAction::Expand(directory.clone()),
            &mut generation,
        );
        advance(&mut files, &mut client, |view| {
            &view.directory == directory && view.page.is_some() && !view.listing_pending
        })
        .await;
    }
    let FilesScreen::Browse(before) = files.screen() else {
        panic!("expanded Files tree must remain open");
    };
    let original_page = before.folder_page(&a).unwrap();
    let root_page = before.folder_page(&file(".")).unwrap();
    let neighbor_page = before.folder_page(&b).unwrap();
    assert!(
        neighbor_page
            .entries
            .iter()
            .any(|entry| entry.name == FilePath::UnixBytes(b"keep.ts".to_vec()))
    );
    let first = &original_page
        .entries
        .first()
        .expect("expanded folder has rows")
        .name;
    let FilePath::UnixBytes(first) = first else {
        panic!("the fixture must expose native directory names");
    };
    let existing = std::str::from_utf8(first).unwrap();
    let project = workspace.paths.workspace();
    fs::write(project.join("a").join(existing), b"new").unwrap();
    fs::write(project.join("a/new-row.ts"), b"new row").unwrap();
    let refreshed = advance(&mut files, &mut client, |view| {
        view.directory == a
            && !view.listing_pending
            && view
                .page
                .as_ref()
                .is_some_and(|page| !Arc::ptr_eq(page, original_page))
    })
    .await;
    assert!(!Arc::ptr_eq(
        refreshed.folder_page(&a).unwrap(),
        original_page
    ));
    assert!(Arc::ptr_eq(
        refreshed.folder_page(&file(".")).unwrap(),
        root_page
    ));
    assert!(Arc::ptr_eq(
        refreshed.folder_page(&b).unwrap(),
        neighbor_page
    ));
    assert!(refreshed.is_expanded(&a) && refreshed.is_expanded(&b));
    workspace.stop(client).await;
}

#[tokio::test]
async fn nested_file_row_uses_its_own_displayed_parent_as_the_drop_folder() {
    let workspace = Workspace::start(&[("a.ts", b"root row"), ("dir/c.ts", b"nested row")]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let unix = |path: &str| FilePath::UnixBytes(path.as_bytes().to_vec());
    let root = file(".");
    let dir = unix("dir");
    let top = unix("a.ts");
    let nested = unix("dir/c.ts");
    let parent = |view: &FilesSnapshot, row: &FilePath| view.entry_parent(row, FileEntryKind::File);
    let initial = advance(&mut files, &mut client, |view| {
        view.directory == root && view.page.is_some() && !view.listing_pending
    })
    .await;
    assert_eq!(parent(&initial, &nested), None);

    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::Expand(dir.clone()),
        &mut generation,
    );
    let expanded = advance(&mut files, &mut client, |view| {
        view.directory == dir && view.page.is_some() && !view.listing_pending
    })
    .await;
    assert_eq!(parent(&expanded, &nested), Some(dir.clone()));
    assert_eq!(parent(&expanded, &top), Some(root.clone()));
    assert!(Arc::ptr_eq(
        expanded.folder_page(&dir).unwrap(),
        expanded.page.as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(
        expanded.folder_page(&root).unwrap(),
        initial.page.as_ref().unwrap()
    ));

    files.browse_action(
        &mut client,
        FilesAction::Focus(root.clone()),
        &mut generation,
    );
    let focused = advance(&mut files, &mut client, |view| {
        view.directory == root && view.page.is_some() && !view.listing_pending
    })
    .await;
    assert_eq!(parent(&focused, &nested), Some(dir));
    assert_eq!(parent(&focused, &top), Some(root));
    assert_eq!(
        fs::read(workspace.paths.workspace().join("dir/c.ts")).unwrap(),
        b"nested row"
    );
    assert_eq!(
        fs::read(workspace.paths.workspace().join("a.ts")).unwrap(),
        b"root row"
    );
    workspace.stop(client).await;
}
