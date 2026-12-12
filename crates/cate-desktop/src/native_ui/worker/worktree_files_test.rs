//! A Files panel bound to a worktree changes that worktree and never the
//! workspace's own checkout.

use super::{
    super::{
        files::{CreateKind, FilesSnapshot},
        files_session::FilesScreen,
        worktree_lifecycle::WorktreeIntent,
    },
    files_panel_test::{open_files_panel, open_worktree_files_panel, panel_files},
    lifecycle_test::fixture_device,
    *,
};
use cate_protocol::file_rpc::{
    CreateEntryRequest, FileEntryKind, FilePath, RemoveEntryRequest, RenameEntryRequest,
};
use cate_test_support::TestRun;
use std::{fs, path::Path, process::Command, sync::Arc, time::Duration};

fn repository(root: &Path) {
    fs::create_dir(root).unwrap();
    fs::write(root.join("notes.txt"), "main").unwrap();
    for args in [
        &["init", "--quiet", "-b", "main"][..],
        &["add", "--", "notes.txt"],
        &["commit", "--quiet", "--no-gpg-sign", "-m", "Baseline"],
    ] {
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
                matches!(panel_files(&state.screen, panel), Some(FilesScreen::Browse(files))
                    if files.entry_error.is_some()
                        || (!files.listing_pending && files.entry_actions_allowed
                            && files.page.is_some() && ready(files)))
            })
            .await
            .unwrap();
        let Some(FilesScreen::Browse(files)) = panel_files(&shown.screen, panel) else {
            unreachable!();
        };
        assert_eq!(files.entry_error, None);
        Arc::clone(files)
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

async fn change_worktree_files(mut worker: Worker, source: &Path, project: &Path) {
    let folder = worker.open(source).await;
    let panel = open_files_panel(&worker.requests, &mut worker.snapshots, &folder).await;
    let files = worker
        .files(&panel, |files| lists(files, "pasted.txt"))
        .await;
    let copy = FilesAction::CopyFiles {
        parent: files.directory.clone(),
        names: vec![native("pasted.txt")],
        page: files.page.clone().unwrap(),
    };
    worker.act(&folder, &panel, copy).await;
    worker
        .snapshots
        .wait_for(|state| {
            state
                .notice
                .as_deref()
                .is_some_and(|notice| notice.starts_with("File copied."))
        })
        .await
        .unwrap();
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
    worker
        .requests
        .send(Request::WorktreeLifecycle {
            folder: folder.clone(),
            intent: WorktreeIntent::Create {
                name: "feature".into(),
            },
        })
        .await
        .unwrap();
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
    let untouched = listing(project);
    let panel = open_worktree_files_panel(
        &worker.requests,
        &mut worker.snapshots,
        &folder,
        Some(worktree.clone()),
    )
    .await;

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
        revision: files.paste_file.as_ref().unwrap().0,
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

#[tokio::test]
async fn a_worktree_files_panel_changes_only_its_checkout() {
    tokio::time::timeout(
        Duration::from_secs(60),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().canonicalize().unwrap();
            let (source, project) = (root.join("source"), root.join("p"));
            fs::create_dir(&source).unwrap();
            fs::write(source.join("pasted.txt"), "pasted").unwrap();
            repository(&project);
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
                ssh_prompt_root: root.clone(),
                ssh_scope: None,
                ssh_releases: None,
                exports: None,
                updates,
                closing,
                quit_blockers: Default::default(),
            };
            let actions = tokio::spawn(async move {
                let worker = Worker {
                    requests,
                    snapshots,
                };
                change_worktree_files(worker, &source, &project).await;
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
