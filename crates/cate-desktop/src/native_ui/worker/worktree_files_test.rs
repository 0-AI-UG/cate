//! A Files panel bound to a worktree changes that worktree and never the
//! workspace's own checkout, also after its worktree is removed.

use super::{
    super::{
        files::{CreateKind, FilesSnapshot},
        files_session::FilesScreen,
        worktree_lifecycle::{Fetch, KeptEditor, WorktreeIntent},
    },
    files_panel_test::{
        self, listing as tree, open_files_panel, open_worktree_files_panel, panel_files,
    },
    lifecycle_test::fixture_device,
    *,
};
use cate_protocol::file_rpc::{
    CreateEntryRequest, FileEntryKind, FilePath, RemoveEntryRequest, RenameEntryRequest,
};
use cate_protocol::repository_rpc::{MoveEditorRequest, StartWorktreeRequest, WorktreeBase};
use cate_test_support::{FixtureProcess, TestRun};
use std::{fs, path::Path, process::Command, sync::Arc, time::Duration};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(root)
        .args(["-c", "user.name=Cate Fixture"])
        .args(["-c", "user.email=fixture@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

fn repository(root: &Path) {
    fs::create_dir(root).unwrap();
    fs::write(root.join("notes.txt"), "main").unwrap();
    git(root, &["init", "--quiet", "-b", "main"]);
    git(root, &["add", "--", "notes.txt"]);
    git(
        root,
        &["commit", "--quiet", "--no-gpg-sign", "-m", "Baseline"],
    );
}

/// The files directly in `root`, apart from Git's and Cate's own.
fn listing(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| !matches!(entry.file_name().to_str(), Some(".git" | ".cate")))
        .map(|entry| {
            (
                entry.file_name().into_string().unwrap(),
                fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

/// Whether a worktree record's `path` is a checkout Cate made in `project`.
fn managed(project: &Path, path: &str) -> bool {
    Path::new(path).starts_with(project.join(".cate/worktrees"))
}

struct Worker {
    requests: mpsc::Sender<Request>,
    snapshots: watch::Receiver<Snapshot>,
}

impl Worker {
    async fn open(&mut self, root: &Path) -> DesktopWorkspace {
        self.requests
            .send(Request::Open(root.to_owned()))
            .await
            .unwrap();
        let shown = self
            .snapshots
            .wait_for(|state| matches!(state.screen, Screen::Trust { .. }))
            .await
            .unwrap()
            .clone();
        let Screen::Trust { request, .. } = shown.screen else {
            unreachable!();
        };
        self.requests
            .send(Request::AnswerTrust {
                request,
                trusted: true,
            })
            .await
            .unwrap();
        DesktopWorkspace::Local(root.to_owned())
    }

    /// The panel's idle listing once it is `ready`; an entry error fails.
    async fn files(
        &mut self,
        panel: &PanelId,
        ready: impl Fn(&FilesSnapshot) -> bool,
    ) -> Arc<FilesSnapshot> {
        let shown = self
            .snapshots
            .wait_for(|state| {
                matches!(tree(&state.screen, panel), Some(files)
                    if files.entry_error.is_some()
                        || (!files.listing_pending && files.entry_actions_allowed
                            && files.page.is_some() && ready(files)))
            })
            .await
            .unwrap();
        let Some(files) = tree(&shown.screen, panel) else {
            unreachable!();
        };
        assert_eq!(files.entry_error, None);
        Arc::new(files.clone())
    }

    async fn until(&mut self, step: &str, ready: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let shown = self.snapshots.wait_for(ready);
        match tokio::time::timeout(Duration::from_secs(15), shown).await {
            Ok(state) => state.unwrap().clone(),
            Err(_) => panic!("waited for {step}"),
        }
    }

    async fn act(&self, folder: &DesktopWorkspace, panel: &PanelId, action: FilesAction) {
        self.requests
            .send(Request::CanvasFiles {
                folder: folder.clone(),
                panel: panel.clone(),
                intent: FilesIntent::Action(action),
            })
            .await
            .unwrap();
    }
}

fn native(name: &str) -> FilePath {
    FilePath::UnixBytes(name.as_bytes().to_vec())
}

fn lists(files: &FilesSnapshot, name: &str) -> bool {
    let name = native(name);
    files
        .page
        .as_ref()
        .is_some_and(|page| page.entries.iter().any(|entry| entry.name == name))
}

/// Copies a file in `source`, then opens `project` with a Files panel bound to
/// a new worktree. Answers its workspace, panel and checkout.
async fn bound_panel(
    worker: &mut Worker,
    source: &Path,
    project: &Path,
) -> (DesktopWorkspace, PanelId, PathBuf) {
    let folder = worker.open(source).await;
    let panel = open_files_panel(&worker.requests, &mut worker.snapshots, &folder).await;
    let files = worker
        .files(&panel, |files| lists(files, "pasted.txt"))
        .await;
    let copy = FilesAction::CopyFiles {
        parent: files.directory.clone(),
        names: vec![native("pasted.txt")],
        page: files.page.clone().unwrap(),
        others: Vec::new(),
    };
    worker.act(&folder, &panel, copy).await;
    worker.requests.send(Request::Back).await.unwrap();
    worker
        .snapshots
        .wait_for(|state| matches!(state.screen, Screen::Welcome))
        .await
        .unwrap();

    let folder = worker.open(project).await;
    worker
        .snapshots
        .wait_for(|state| {
            matches!(&state.screen, Screen::Workspace { document: Some(document), .. }
                if document.layout.is_some())
        })
        .await
        .unwrap();
    let ask = |intent| Request::WorktreeLifecycle {
        folder: folder.clone(),
        intent,
    };
    let load = ask(WorktreeIntent::LoadBases);
    worker.requests.send(load).await.unwrap();
    let listed = worker
        .snapshots
        .wait_for(|state| {
            matches!(&state.screen, Screen::Workspace { worktree_lifecycle, .. }
                if worktree_lifecycle.bases.list.is_some())
        })
        .await
        .unwrap()
        .clone();
    let Screen::Workspace {
        worktree_lifecycle, ..
    } = &listed.screen
    else {
        unreachable!();
    };
    let bases = worktree_lifecycle.bases.list.as_ref().unwrap();
    let base = bases.branches.current.clone().unwrap();
    let create = ask(WorktreeIntent::Create(StartWorktreeRequest {
        name: "feature".into(),
        from: WorktreeBase::Branch(base),
    }));
    worker.requests.send(create).await.unwrap();
    let shown = worker
        .snapshots
        .wait_for(|state| {
            matches!(&state.screen, Screen::Workspace { document: Some(document), .. }
                if document.document.worktrees.values().any(|record| managed(project, &record.path)))
        })
        .await
        .unwrap()
        .clone();
    let Screen::Workspace {
        document: Some(document),
        ..
    } = &shown.screen
    else {
        unreachable!();
    };
    let (worktree, record) = document
        .document
        .worktrees
        .iter()
        .find(|(_, record)| managed(project, &record.path))
        .unwrap();
    let checkout = PathBuf::from(&record.path);
    let load = ask(WorktreeIntent::LoadReports(Default::default(), Fetch::No));
    worker.requests.send(load).await.unwrap();
    worker
        .snapshots
        .wait_for(|state| {
            matches!(&state.screen, Screen::Workspace { worktree_lifecycle, .. }
                if worktree_lifecycle.reports.summaries.len() == 2
                    && worktree_lifecycle.reports.summaries.contains_key(&Some(record.path.clone())))
        })
        .await
        .unwrap();
    let panel = open_worktree_files_panel(
        &worker.requests,
        &mut worker.snapshots,
        &folder,
        Some(worktree.clone()),
    )
    .await;
    (folder, panel, checkout)
}

async fn change_worktree_files(mut worker: Worker, source: &Path, project: &Path) {
    let untouched = listing(project);
    let (folder, panel, checkout) = bound_panel(&mut worker, source, project).await;
    let files = worker
        .files(&panel, |files| {
            lists(files, "notes.txt") && files.paste_file.is_some()
        })
        .await;
    let parent = files.directory.clone();
    let create = FilesAction::CreateEntry {
        kind: CreateKind::File,
        request: CreateEntryRequest {
            parent: parent.clone(),
            name: FilePath::Utf8("draft.txt".into()),
        },
        page: files.page.clone().unwrap(),
    };
    worker.act(&folder, &panel, create).await;
    let files = worker
        .files(&panel, |files| lists(files, "draft.txt"))
        .await;

    let rename = FilesAction::RenameEntry {
        kind: FileEntryKind::File,
        request: RenameEntryRequest {
            parent: parent.clone(),
            name: native("draft.txt"),
            new_name: FilePath::Utf8("final.txt".into()),
            observed: None,
        },
        page: files.page.clone().unwrap(),
    };
    worker.act(&folder, &panel, rename).await;
    let files = worker
        .files(&panel, |files| {
            lists(files, "final.txt") && !lists(files, "draft.txt")
        })
        .await;

    let paste = FilesAction::PasteFile {
        parent: parent.clone(),
        page: files.page.clone().unwrap(),
        revision: Some(files.paste_file.as_ref().unwrap().0),
    };
    worker.act(&folder, &panel, paste).await;
    let files = worker
        .files(&panel, |files| lists(files, "pasted.txt"))
        .await;

    // The main checkout has a file of this name too.
    let remove = FilesAction::RemoveEntry {
        kind: FileEntryKind::File,
        request: RemoveEntryRequest {
            entry: CreateEntryRequest {
                parent,
                name: native("notes.txt"),
            },
            observed: None,
        },
        page: files.page.clone().unwrap(),
    };
    worker.act(&folder, &panel, remove).await;
    worker
        .files(&panel, |files| !lists(files, "notes.txt"))
        .await;

    assert_eq!(
        listing(&checkout),
        [
            ("final.txt".to_owned(), Vec::new()),
            ("pasted.txt".to_owned(), b"pasted".to_vec()),
        ]
    );
    assert_eq!(listing(project), untouched);
    assert_eq!(untouched, [("notes.txt".to_owned(), b"main".to_vec())]);
}

/// The panel still holds its last listing when the worktree goes away.
async fn act_on_a_removed_worktree(mut worker: Worker, source: &Path, project: &Path) {
    let untouched = listing(project);
    let (folder, panel, checkout) = bound_panel(&mut worker, source, project).await;
    let files = worker
        .files(&panel, |files| {
            lists(files, "notes.txt") && files.paste_file.is_some()
        })
        .await;
    let page = files.page.clone().unwrap();
    let revision = files.paste_file.as_ref().unwrap().0;
    // Cate locks its worktrees, so Git wants the force twice.
    let removed = checkout.to_str().unwrap();
    git(
        project,
        &["worktree", "remove", "--force", "--force", removed],
    );
    let gone = |state: &Snapshot| {
        matches!(tree(&state.screen, &panel), Some(files)
            if files.page.is_none() && files.cached.is_empty() && !files.listing_pending
                && files.entry_error.is_none()
                && files.listing_error.as_deref()
                    == Some("This panel's worktree is not available here."))
    };
    worker.snapshots.wait_for(gone).await.unwrap();

    // The checkout's own folder, and the workspace's with the same names.
    for parent in [files.directory.clone(), FilePath::Utf8(".".into())] {
        let entry = |name: &str| CreateEntryRequest {
            parent: parent.clone(),
            name: native(name),
        };
        for action in [
            FilesAction::CreateEntry {
                kind: CreateKind::File,
                request: entry("draft.txt"),
                page: page.clone(),
            },
            FilesAction::RenameEntry {
                kind: FileEntryKind::File,
                request: RenameEntryRequest {
                    parent: parent.clone(),
                    name: native("notes.txt"),
                    new_name: FilePath::Utf8("final.txt".into()),
                    observed: None,
                },
                page: page.clone(),
            },
            FilesAction::PasteFile {
                parent: parent.clone(),
                page: page.clone(),
                revision: Some(revision),
            },
            FilesAction::RemoveEntry {
                kind: FileEntryKind::File,
                request: RemoveEntryRequest {
                    entry: entry("notes.txt"),
                    observed: None,
                },
                page: page.clone(),
            },
            FilesAction::OpenFile(parent.join_name(&native("notes.txt")).unwrap()),
        ] {
            worker.act(&folder, &panel, action).await;
        }
    }
    // The worker takes requests in order, so this listing follows them all.
    let primary = open_files_panel(&worker.requests, &mut worker.snapshots, &folder).await;
    let files = worker
        .files(&primary, |files| lists(files, "notes.txt"))
        .await;
    assert_eq!(files.paste_file.as_ref().unwrap().0, revision);
    assert!(gone(&worker.snapshots.borrow()));
    assert!(!checkout.exists());
    assert_eq!(listing(project), untouched);
}

/// The menu's Discard: one confirmation, then the checkout, its panel and its
/// record are gone.
async fn discard_a_worktree(mut worker: Worker, source: &Path, project: &Path) {
    let untouched = listing(project);
    let (folder, panel, checkout) = bound_panel(&mut worker, source, project).await;
    fs::write(checkout.join("notes.txt"), "edited").unwrap();
    let document = |state: &Snapshot| match &state.screen {
        Screen::Workspace {
            document: Some(document),
            worktree_lifecycle,
            ..
        } => Some((document.document.clone(), Arc::clone(worktree_lifecycle))),
        _ => None,
    };
    let (shown, _) = document(&worker.snapshots.borrow()).unwrap();
    let worktree = shown.panels[&panel].worktree.clone().unwrap();
    let ask = |intent| Request::WorktreeLifecycle {
        folder: folder.clone(),
        intent,
    };
    let prepare = ask(WorktreeIntent::PrepareDiscard(vec![(
        worktree.clone(),
        Default::default(),
    )]));
    worker.requests.send(prepare).await.unwrap();
    let settled = worker
        .snapshots
        .wait_for(|state| {
            document(state).is_some_and(|(_, lifecycle)| {
                lifecycle.confirmation.is_some() || lifecycle.error.is_some()
            })
        })
        .await
        .unwrap()
        .clone();
    let (_, lifecycle) = document(&settled).unwrap();
    assert_eq!(lifecycle.error, None);
    let confirmation = lifecycle.confirmation.clone().unwrap();
    assert_eq!(
        confirmation.detail,
        "This deletes the parallel branch and everything in it.\n\
         Its 1 open panel will be closed.\n\
         WARNING: uncommitted changes here will be lost."
    );
    let confirm = ask(WorktreeIntent::Confirm(confirmation));
    worker.requests.send(confirm).await.unwrap();
    let settled = worker
        .snapshots
        .wait_for(|state| {
            document(state).is_some_and(|(document, lifecycle)| {
                !document.panels.contains_key(&panel) || lifecycle.error.is_some()
            })
        })
        .await
        .unwrap()
        .clone();
    assert_eq!(document(&settled).unwrap().1.error, None);
    worker
        .snapshots
        .wait_for(|state| {
            document(state).is_some_and(|(document, _)| !document.worktrees.contains_key(&worktree))
        })
        .await
        .unwrap();
    assert!(!checkout.exists());
    assert_eq!(listing(project), untouched);
}

/// The tab's switch: unsaved text holds the panel back until the person agrees,
/// then it shows the same file of the primary checkout.
async fn move_an_unsaved_editor(mut worker: Worker, source: &Path, project: &Path) {
    let (folder, panel, checkout) = bound_panel(&mut worker, source, project).await;
    fs::write(project.join("notes.txt"), "primary").unwrap();
    let files = worker
        .files(&panel, |files| lists(files, "notes.txt"))
        .await;
    let file = files.directory.join_name(&native("notes.txt")).unwrap();
    // As the tree names it to the canvas: within the checkout.
    let file = files.local_path(&file).unwrap();
    files_panel_test::open_in_panel(
        &worker.requests,
        &mut worker.snapshots,
        &folder,
        &panel,
        file,
    )
    .await;
    let shows = |state: &Snapshot, text: &str, dirty: bool| {
        matches!(panel_files(&state.screen, &panel), Some(FilesScreen::Editor(_, editor))
            if editor.text.as_deref() == Some(text) && editor.dirty == dirty
                && !editor.busy && editor.draft_basis.is_some())
    };
    let opened = worker
        .until("the opened file", |state| shows(state, "main", false))
        .await;
    let Some(FilesScreen::Editor(id, editor)) = panel_files(&opened.screen, &panel) else {
        unreachable!();
    };
    let draft = EditorAction::Draft(EditorDraftInput {
        revision: 1,
        basis: editor.draft_basis.clone().unwrap(),
        text: Some("typed".into()),
        save: None,
    });
    let typed = Request::CanvasFiles {
        folder: folder.clone(),
        panel: panel.clone(),
        intent: FilesIntent::Editor(*id, draft),
    };
    worker.requests.send(typed).await.unwrap();
    worker
        .until("the typed text", |state| shows(state, "typed", true))
        .await;

    let request = |discard| MoveEditorRequest {
        panel: panel.clone(),
        worktree: None,
        discard,
    };
    let ask = |discard| Request::WorktreeLifecycle {
        folder: folder.clone(),
        intent: WorktreeIntent::MoveEditor(request(discard)),
    };
    worker.requests.send(ask(false)).await.unwrap();
    let kept = KeptEditor {
        request: request(false),
        error: None,
    };
    worker
        .until("the refusal", |state| {
            matches!(&state.screen, Screen::Workspace { worktree_lifecycle, .. }
                if worktree_lifecycle.kept_editor == Some((1, kept.clone())))
        })
        .await;
    assert!(shows(&worker.snapshots.borrow(), "typed", true));
    worker.requests.send(ask(true)).await.unwrap();
    worker
        .until("the primary file", |state| shows(state, "primary", false))
        .await;
    assert_eq!(fs::read(checkout.join("notes.txt")).unwrap(), b"main");
    assert_eq!(fs::read(project.join("notes.txt")).unwrap(), b"primary");
}

/// A merge waits in the person's hook. The worker goes on with everything else
/// and shows the merge once Git has ended.
async fn work_while_a_hook_waits(mut worker: Worker, source: &Path, project: &Path) {
    let (folder, panel, checkout) = bound_panel(&mut worker, source, project).await;
    let commit = |root: &Path, name: &str| {
        fs::write(root.join(name), name).unwrap();
        git(root, &["add", "--all"]);
        git(
            root,
            &["commit", "--quiet", "--no-gpg-sign", "-m", "Fixture"],
        );
    };
    commit(project, "primary.txt");
    commit(&checkout, "topic.txt");
    let (held, go) = (source.join("held"), source.join("go"));
    let hook = project.join(".git/hooks/pre-merge-commit");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        format!(
            "#!/bin/sh\n: > '{}'\nwhile [ ! -e '{}' ]; do sleep 0.1; done\n",
            held.display(),
            go.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    let lifecycle = |state: &Snapshot| match &state.screen {
        Screen::Workspace {
            worktree_lifecycle, ..
        } => Some(Arc::clone(worktree_lifecycle)),
        _ => None,
    };
    let shown = worker.snapshots.borrow().clone();
    let Screen::Workspace {
        document: Some(document),
        ..
    } = &shown.screen
    else {
        unreachable!();
    };
    let worktree = document.document.panels[&panel].worktree.clone().unwrap();
    let ask = |intent| Request::WorktreeLifecycle {
        folder: folder.clone(),
        intent,
    };
    let prepare = ask(WorktreeIntent::PrepareMerge(worktree));
    worker.requests.send(prepare).await.unwrap();
    let asked = worker
        .until("the merge question", |state| {
            lifecycle(state).is_some_and(|it| it.confirmation.is_some() || it.error.is_some())
        })
        .await;
    let asked = lifecycle(&asked).unwrap();
    assert_eq!(asked.error, None);
    let confirm = WorktreeIntent::Confirm(asked.confirmation.clone().unwrap());
    worker.requests.send(ask(confirm)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while !held.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the hook starts");

    // A new panel, a listing and a change of a file all go through.
    let primary = open_files_panel(&worker.requests, &mut worker.snapshots, &folder).await;
    let files = worker
        .files(&primary, |files| lists(files, "primary.txt"))
        .await;
    let create = FilesAction::CreateEntry {
        kind: CreateKind::File,
        request: CreateEntryRequest {
            parent: files.directory.clone(),
            name: FilePath::Utf8("beside.txt".into()),
        },
        page: files.page.clone().unwrap(),
    };
    worker.act(&folder, &primary, create).await;
    worker
        .files(&primary, |files| lists(files, "beside.txt"))
        .await;
    assert!(project.join("beside.txt").exists());
    let waiting = lifecycle(&worker.snapshots.borrow()).unwrap();
    assert!(waiting.busy.is_some() && waiting.error.is_none());

    fs::write(&go, "").unwrap();
    let merged = worker
        .until("the end of the merge", |state| {
            lifecycle(state).is_some_and(|it| it.busy.is_none())
        })
        .await;
    assert_eq!(lifecycle(&merged).unwrap().error, None);
    assert!(project.join("topic.txt").exists());
    assert!(!project.join(".git/MERGE_HEAD").exists());
}

/// The runtime of `project`, whose shell and Git use a home folder of its own.
async fn start_runtime(root: &Path, project: &Path) -> FixtureProcess {
    let home = root.join("home");
    fs::create_dir(&home).unwrap();
    let mut runtime = FixtureProcess::spawn(
        Command::new(std::env::var_os("CATE_TEST_ENGINE").expect("inject a fixture engine"))
            .arg("serve")
            .arg(project)
            .arg("--data-root")
            .arg(root.join("d"))
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(&home)
            .args(["--login-environment-program", "/usr/bin/env"])
            .env("HOME", &home)
            .current_dir(root),
    )
    .unwrap();
    runtime.read_json("").await.unwrap();
    runtime
}

/// Runs `actions` against a worker, a folder to copy from and a repository.
async fn with_worker<F: Future<Output = ()> + Send + 'static>(
    actions: impl FnOnce(Worker, PathBuf, PathBuf) -> F,
) {
    tokio::time::timeout(
        Duration::from_secs(60),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().canonicalize().unwrap();
            let (source, project) = (root.join("source"), root.join("p"));
            fs::create_dir(&source).unwrap();
            fs::write(source.join("pasted.txt"), "pasted").unwrap();
            repository(&project);
            let _runtime = start_runtime(&root, &project).await;
            let mut device = fixture_device(&root, root.join("d")).await;
            let (requests, incoming) = mpsc::channel(8);
            let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
            let (_drafts, drafts) = watch::channel(EditorDrafts::new());
            let (updates, snapshots) = watch::channel(Snapshot::starting());
            let (shutdown, closing) = watch::channel(false);
            let mut owner = Owner {
                incoming,
                demanded_canvas,
                presence_input: watch::channel(None).1,
                drafts,
                editor_generation: 0,
                ssh_launcher: PathBuf::from("/usr/bin/ssh"),
                ssh_helper: std::env::current_exe().unwrap(),
                ssh_prompts: root.clone().into(),
                ssh_scope: None,
                ssh_releases: None,
                computer: Default::default(),
                exports: None,
                updates,
                closing,
                quit_blockers: Default::default(),
            };
            let worker = Worker {
                requests,
                snapshots,
            };
            let actions = actions(worker, source, project);
            let actions = tokio::spawn(async move {
                actions.await;
                shutdown.send_replace(true);
            });
            Box::pin(owner.drive(device.workspaces())).await.unwrap();
            actions.await.unwrap();
            for mut child in device.finish_exit().await.unwrap() {
                if child.try_wait().unwrap().is_none() {
                    child.kill().unwrap();
                }
                child.wait().unwrap();
            }
        }),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_worktree_files_panel_changes_only_its_checkout() {
    with_worker(|worker, source, project| async move {
        change_worktree_files(worker, &source, &project).await;
    })
    .await;
}

#[tokio::test]
async fn a_files_panel_whose_worktree_is_removed_refuses_every_action() {
    with_worker(|worker, source, project| async move {
        act_on_a_removed_worktree(worker, &source, &project).await;
    })
    .await;
}

#[tokio::test]
async fn discarding_a_worktree_deletes_its_checkout_panel_and_record() {
    with_worker(|worker, source, project| async move {
        discard_a_worktree(worker, &source, &project).await;
    })
    .await;
}

#[tokio::test]
async fn an_editor_with_unsaved_text_moves_to_another_checkout_once_agreed() {
    with_worker(|worker, source, project| async move {
        move_an_unsaved_editor(worker, &source, &project).await;
    })
    .await;
}

#[tokio::test]
async fn a_merge_that_waits_in_a_hook_leaves_the_worker_free() {
    with_worker(|worker, source, project| async move {
        work_while_a_hook_waits(worker, &source, &project).await;
    })
    .await;
}

/// The primary checkout's Check out: refused with uncommitted changes, which
/// stay, then it is back on the base branch.
async fn check_out_the_base(mut worker: Worker, project: &Path) {
    git(project, &["switch", "--quiet", "-c", "rootwork"]);
    fs::write(project.join("notes.txt"), "unsaved work").unwrap();
    let folder = worker.open(project).await;
    worker
        .snapshots
        .wait_for(|state| {
            matches!(&state.screen, Screen::Workspace { document: Some(document), .. }
                if document.layout.is_some())
        })
        .await
        .unwrap();
    let ask = || Request::WorktreeLifecycle {
        folder: folder.clone(),
        intent: WorktreeIntent::CheckoutBase,
    };
    let lifecycle = |state: &Snapshot| match &state.screen {
        Screen::Workspace {
            worktree_lifecycle, ..
        } => Some(Arc::clone(worktree_lifecycle)),
        _ => None,
    };
    let branch = || fs::read_to_string(project.join(".git/HEAD")).unwrap();

    worker.requests.send(ask()).await.unwrap();
    let refused = worker
        .snapshots
        .wait_for(|state| lifecycle(state).is_some_and(|it| it.error.is_some()))
        .await
        .unwrap()
        .clone();
    assert_eq!(
        lifecycle(&refused).unwrap().error.as_deref(),
        Some("Commit or stash changes before checking out main.")
    );
    assert_eq!(branch(), "ref: refs/heads/rootwork\n");

    fs::write(project.join("notes.txt"), "main").unwrap();
    worker.requests.send(ask()).await.unwrap();
    let settled = worker
        .snapshots
        .wait_for(|state| {
            lifecycle(state).is_some_and(|it| it.busy.is_none() && it.error.is_none())
                && branch() == "ref: refs/heads/main\n"
        })
        .await
        .unwrap()
        .clone();
    assert_eq!(lifecycle(&settled).unwrap().error, None);
}

#[tokio::test]
async fn checking_out_the_base_keeps_uncommitted_changes() {
    with_worker(|worker, _, project| async move {
        check_out_the_base(worker, &project).await;
    })
    .await;
}
