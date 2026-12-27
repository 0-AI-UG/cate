#![cfg(unix)]
//! What this device keeps of a workspace: how it arranged the windows, never
//! sent to the runtime, and its recovery checkpoint.

use cate_client::DocumentConnectionState;
use cate_desktop::LocalDocumentSession;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{
    Axis, Batch, ClientId, Dock, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget,
    WindowId,
};
use cate_protocol::ClientDeclaration;
use cate_test_support::{FixtureProcess, TestRun};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command, time::Duration};

struct Workspace {
    run: TestRun,
    paths: WorkspacePaths,
    _engine: FixtureProcess,
}

impl Workspace {
    async fn start() -> Self {
        Self::start_prepared(|_, _| ()).await
    }

    /// Lets `prepare` write into the folder of the test and of the workspace.
    async fn start_prepared(prepare: impl FnOnce(&Path, &Path)) -> Self {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = run.root().join("p");
        fs::create_dir(&project).unwrap();
        let data = DataPaths::new(&run.root().join("d")).unwrap();
        let paths = WorkspacePaths::new(&project, &data).unwrap();
        prepare(run.root(), paths.directory());
        let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject a fixture engine");
        let mut serve = Command::new(engine);
        serve
            .env_clear()
            .current_dir(run.root())
            .arg("serve")
            .arg(paths.workspace())
            .arg("--data-root")
            .arg(paths.data_root())
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(run.root());
        let mut engine = FixtureProcess::spawn(&mut serve).unwrap();
        engine.read_json("").await.unwrap();
        Self {
            run,
            paths,
            _engine: engine,
        }
    }

    /// The next free window of this device, showing the document.
    async fn window(&self) -> LocalDocumentSession {
        self.window_of("device", "workspace").await
    }

    async fn window_of(&self, client: &str, scope: &str) -> LocalDocumentSession {
        let mut session = LocalDocumentSession::open_recoverable_window(
            ClientId::new(client).unwrap(),
            scope.into(),
            self.run.root().join("client"),
        )
        .await
        .unwrap();
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: vec![3],
            name: "Window layouts".into(),
            features: vec![],
        };
        session
            .connect(&self.paths.socket(), declaration)
            .await
            .unwrap();
        while session.core().state() != DocumentConnectionState::Live {
            session.step().await.unwrap();
        }
        session
    }

    fn layouts(&self) -> std::path::PathBuf {
        self.run.root().join("client/window-layouts.json")
    }
}

fn main_dock(session: &LocalDocumentSession) -> Option<Dock> {
    let docks = session.core().projection()?.window_docks();
    docks.get(&WindowId::main()).cloned()
}

async fn create(session: &mut LocalDocumentSession, name: &str, target: PlacementTarget) {
    let panel = Panel {
        kind: PanelKind::Surface,
        title: name.into(),
        canvas: None,
        worktree: None,
        fields: Default::default(),
    };
    let id = PanelId::new(name).unwrap();
    session
        .submit(Batch {
            operations: vec![Operation::CreatePanel { id, panel, target }],
            discard: Default::default(),
        })
        .unwrap();
    while session.core().projection().unwrap().pending().count() > 0 {
        session.step().await.unwrap();
    }
}

/// Two panels, the second in a pane of its own at the right.
async fn split(session: &mut LocalDocumentSession) -> Dock {
    create(session, "left", PlacementTarget::window(WindowId::main())).await;
    let beside = PlacementTarget::Split {
        stack: main_dock(session).unwrap().id().clone(),
        new_stack: DockId::new("right-pane").unwrap(),
        split: DockId::new("divider").unwrap(),
        axis: Axis::Horizontal,
        ratio: 0.7,
        before: false,
    };
    create(session, "right", beside).await;
    let dock = main_dock(session).unwrap();
    assert_eq!(dock.stacks().len(), 2);
    dock
}

async fn close(mut session: LocalDocumentSession) {
    session.persist().await.unwrap();
    session.disconnect();
}

async fn timely(test: impl Future<Output = ()>) {
    tokio::time::timeout(Duration::from_secs(60), test)
        .await
        .expect("window layouts did not settle");
}

#[tokio::test]
async fn a_client_finds_its_windows_split_as_it_left_them() {
    timely(async {
        let workspace = Workspace::start().await;
        let mut first = workspace.window().await;
        let arranged = split(&mut first).await;
        close(first).await;

        let again = workspace.window().await;
        assert_eq!(main_dock(&again), Some(arranged));
        close(again).await;
        let stored = fs::read_dir(workspace.paths.directory()).unwrap();
        for file in stored.flatten().filter(|file| file.path().is_file()) {
            let text = String::from_utf8_lossy(&fs::read(file.path()).unwrap()).into_owned();
            assert!(!text.contains("right-pane"), "{:?}", file.file_name());
        }
    })
    .await;
}

#[tokio::test]
async fn a_second_window_starts_from_the_first_ones_layout_and_goes_its_own_way() {
    timely(async {
        let workspace = Workspace::start().await;
        let mut first = workspace.window().await;
        let arranged = split(&mut first).await;
        first.persist().await.unwrap();

        let mut second = workspace.window().await;
        assert_eq!(main_dock(&second), Some(arranged.clone()));
        let join = Operation::MovePanel {
            id: PanelId::new("right").unwrap(),
            target: PlacementTarget::Tab {
                stack: arranged.stacks()[0].0.clone(),
                index: 1,
            },
        };
        assert!(second.edit_window(&join));
        assert_eq!(main_dock(&second).unwrap().stacks().len(), 1);
        assert_eq!(main_dock(&first), Some(arranged.clone()));
        close(second).await;
        let second = workspace.window().await;
        assert_eq!(main_dock(&second).unwrap().stacks().len(), 1);
        close(second).await;
        close(first).await;
    })
    .await;
}

#[tokio::test]
async fn a_layout_file_that_cannot_be_read_is_set_aside_and_blocks_nothing() {
    timely(async {
        const DAMAGED: &[u8] = b"{ damaged\n";
        let workspace = Workspace::start().await;
        let mut first = workspace.window().await;
        split(&mut first).await;
        close(first).await;
        fs::write(workspace.layouts(), DAMAGED).unwrap();

        let again = workspace.window().await;
        let dock = main_dock(&again).unwrap();
        assert_eq!(dock.stacks().len(), 1, "both panels are shown as tabs");
        assert_eq!(dock.panels().count(), 2);
        close(again).await;
        let kept = fs::read_dir(workspace.run.root().join("client")).unwrap();
        let mut kept = kept.map(|file| file.unwrap().path()).filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            name.starts_with("window-layouts.json.")
        });
        assert_eq!(fs::read(kept.next().unwrap()).unwrap(), DAMAGED);
    })
    .await;
}

/// Both files are of one workspace, as the Cate before windows were lists
/// wrote them.
#[tokio::test]
async fn a_workspace_of_an_older_cate_opens_empty_and_editable_and_its_files_are_kept() {
    const DOCUMENT: &str = include_str!("../../../fixtures/workspace/document-format-1.json");
    const CHECKPOINT: &str =
        include_str!("../../../fixtures/workspace/document-recovery-version-1.json");
    const CLIENT: &str = "796693230c99e00fa99c66739cb44141838caebaac65bca7386e9cb808113590";
    const SCOPE: &str = "50a2e98f87f33bbb6dd17dfaf3f28fba";
    fn write(directory: &Path, name: &str, text: &str) {
        cate_foundation::prepare_private_directory(directory).unwrap();
        let file = directory.join(name);
        fs::write(&file, text).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    timely(async {
        let workspace = Workspace::start_prepared(|root, directory| {
            write(directory, "document.json", DOCUMENT);
            write(&root.join("client"), "document-recovery.json", CHECKPOINT);
        })
        .await;
        for start in 0..2 {
            let mut window = workspace.window_of(CLIENT, SCOPE).await;
            let confirmed = window.core().projection().unwrap().confirmed();
            assert_eq!(confirmed.warnings, []);
            assert_eq!(confirmed.document.panels.len(), start);
            if start == 0 {
                let target = PlacementTarget::window(WindowId::main());
                create(&mut window, "new", target).await;
            }
            close(window).await;
        }
        let kept = |file: std::path::PathBuf| fs::read_to_string(file).unwrap();
        let directory = workspace.paths.directory();
        assert_eq!(kept(directory.join("document.json.format-1")), DOCUMENT);
        let client = workspace.run.root().join("client");
        assert_eq!(
            kept(client.join("document-recovery.json.format-1")),
            CHECKPOINT
        );
    })
    .await;
}
