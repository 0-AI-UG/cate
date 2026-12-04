use super::*;
use cate_client::TrustState;
use cate_desktop::LocalDocumentSession;
use cate_model::{
    Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::ClientDeclaration;
use std::future::Future;

struct OpeningWindow {
    requests: mpsc::Sender<Request>,
    snapshots: watch::Receiver<Snapshot>,
    folder: PathBuf,
}

impl OpeningWindow {
    fn workspace(&self) -> DesktopWorkspace {
        DesktopWorkspace::Local(self.folder.clone())
    }

    async fn welcome(&mut self) {
        self.snapshots
            .wait_for(|snapshot| matches!(snapshot.screen, Screen::Welcome))
            .await
            .unwrap();
    }

    async fn open_and_accept(&mut self) {
        open_after_trust(
            &self.requests,
            &mut self.snapshots,
            self.folder.clone(),
            None,
            true,
        )
        .await;
    }
}

async fn stop_fixture(mut runtime: FixtureProcess) {
    let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
    kill_process(pid, Signal::TERM).unwrap();
    assert!(runtime.wait().await.unwrap().success());
}

async fn save_trust_and_layout(paths: &WorkspacePaths) -> EpochId {
    let mut seed = LocalDocumentSession::new(ClientId::new("workspace-opening-setup").unwrap());
    seed.enable_trust().unwrap();
    seed.connect(
        &paths.socket(),
        ClientDeclaration {
            public_key: vec![111],
            name: "fixture setup".into(),
            features: vec![],
        },
    )
    .await
    .unwrap();
    while !seed
        .trust()
        .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
        || seed.core().projection().is_none()
    {
        seed.step().await.unwrap();
    }
    seed.decide_trust(true).unwrap();
    while !seed.workspace_ready() || seed.trust().unwrap().state() != TrustState::Trusted {
        seed.step().await.unwrap();
    }
    let epoch = seed.core().projection().unwrap().confirmed().epoch.clone();
    seed.submit(Batch {
        operations: vec![Operation::CreatePanel {
            id: PanelId::new("retained-surface").unwrap(),
            panel: Panel {
                kind: PanelKind::Surface,
                title: "Persisted workspace layout".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("retained-dock").unwrap(),
            },
        }],
        discard: Default::default(),
    })
    .unwrap();
    while seed
        .core()
        .projection()
        .unwrap()
        .confirmed()
        .durable_through
        < 1
    {
        seed.step().await.unwrap();
    }
    seed.disconnect();
    epoch
}

async fn with_window<F, Fut>(saved: bool, action: F)
where
    F: FnOnce(OpeningWindow, Option<EpochId>) -> Fut,
    Fut: Future<Output = ()>,
{
    tokio::time::timeout(
        Duration::from_secs(30),
        Box::pin(async {
            let run = TestRun::new_in(Path::new("/tmp")).unwrap();
            let folder = run.root().join("p");
            let data = run.root().join("d");
            fs::create_dir(&folder).unwrap();
            fs::create_dir(run.root().join("home")).unwrap();
            let folder = folder.canonicalize().unwrap();
            let paths = WorkspacePaths::new(&folder, &DataPaths::new(&data).unwrap()).unwrap();
            let mut runtime = start_fixture_runtime(run.root(), &folder, &data).await;
            let old_epoch = if saved {
                let epoch = save_trust_and_layout(&paths).await;
                stop_fixture(runtime).await;
                runtime = start_fixture_runtime(run.root(), &folder, &data).await;
                Some(epoch)
            } else {
                None
            };
            let engine_root = run.root().join("empty-engine-root");
            prepare_private_directory(&engine_root).unwrap();
            let (key, _) = SigningKey::generate().unwrap();
            let mut device = DesktopDevice::open(DesktopDeviceConfig {
                data_root: data,
                engine_root,
                release_key: *key.public_key(),
                client_name: "workspace opening fixture".into(),
                client_features: Vec::new(),
                idle_grace: Duration::from_secs(5),
                feed: None,
                bundled_engine: None,
            })
            .await
            .unwrap();
            let (requests, incoming) = mpsc::channel(8);
            let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
            let (_drafts, drafts) = watch::channel(None);
            let (updates, snapshots) = watch::channel(Snapshot::starting());
            let (shutdown, closing) = watch::channel(false);
            let mut owner = Owner {
                incoming,
                demanded_canvas,
                presence_input: watch::channel(None).1,
                drafts,
                editor_generation: 0,
                ssh_launcher: run.root().join("unused-ssh"),
                ssh_helper: std::env::current_exe().unwrap(),
                ssh_prompt_root: run.root().to_owned(),
                ssh_scope: None,
                ssh_releases: None,
                exports: None,
                updates,
                closing,
                quit_blockers: Default::default(),
            };
            let actions = async {
                let mut window = OpeningWindow {
                    requests,
                    snapshots,
                    folder,
                };
                window.welcome().await;
                action(window, old_epoch).await;
                shutdown.send_replace(true);
            };
            let (outcome, ()) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
            outcome.unwrap();
            assert!(device.finish_exit().await.unwrap().is_empty());
            stop_fixture(runtime).await;
        }),
    )
    .await
    .expect("private workspace opening fixture deadline");
}

#[tokio::test]
async fn the_native_window_has_no_live_workspace_before_open_or_after_leaving_one() {
    with_window(false, |mut window, _| async move {
        assert!(window.snapshots.borrow().history.listed.is_empty());
        assert!(matches!(window.snapshots.borrow().screen, Screen::Welcome));
        window.open_and_accept().await;
        let workspace = window.workspace();
        assert!(
            matches!(&window.snapshots.borrow().screen, Screen::Workspace {
            folder, document: Some(_), ..
        } if folder == &workspace)
        );
        window.requests.send(Request::Back).await.unwrap();
        window.welcome().await;
        let after = window.snapshots.borrow();
        assert!(matches!(after.screen, Screen::Welcome));
        assert!(after.history.listed.contains(&workspace));
    })
    .await;
}

#[tokio::test]
async fn persisted_trust_opens_the_first_confirmed_layout_without_another_question() {
    with_window(true, |mut window, epoch| async move {
        let workspace = window.workspace();
        window.requests.send(Request::Open(window.folder.clone())).await.unwrap();
        let mut opening = false;
        loop {
            let state = window.snapshots.borrow_and_update();
            match &state.screen {
                Screen::Welcome => {}
                Screen::Opening => opening = true,
                Screen::Workspace {
                    folder, status, document: Some(document), connection_problem: None, ..
                } if folder == &workspace => {
                    let layout = document.layout.as_ref().unwrap();
                    assert_ne!(Some(&layout.epoch), epoch.as_ref());
                    assert!(document.document.panels.contains_key(&PanelId::new("retained-surface").unwrap()));
                    assert_eq!(*status, TRUSTED_STATUS);
                    assert!(opening, "the native owner did not report Opening before the trusted layout");
                    break;
                }
                _ => panic!("a previously trusted workspace did not proceed from Opening to its first confirmed layout"),
            }
            drop(state);
            window.snapshots.changed().await.unwrap();
        }
    }).await;
}

#[tokio::test]
async fn reopening_the_current_workspace_reuses_its_native_attachment_without_a_question() {
    with_window(false, |mut window, _| async move {
        window.open_and_accept().await;
        let workspace = window.workspace();
        let first = window
            .snapshots
            .wait_for(|state| {
                matches!(&state.screen, Screen::Workspace {
            folder, document: Some(document), presence: Some(_), ..
        } if folder == &workspace && document.file_attachment.is_some())
            })
            .await
            .unwrap();
        let Screen::Workspace {
            document: Some(document),
            presence: Some(presence),
            ..
        } = &first.screen
        else {
            unreachable!()
        };
        let attachment = document.file_attachment;
        let presence_attachment = presence.attachment;
        drop(first);

        window
            .requests
            .send(Request::SavedWorkspace(
                workspace.clone(),
                SavedWorkspaceAction::Open,
            ))
            .await
            .unwrap();
        // A later Files request gives the active worker a visible receipt
        // after it has consumed the duplicate open in the same queue.
        window
            .requests
            .send(Request::Files {
                folder: workspace.clone(),
                intent: FilesIntent::Open,
            })
            .await
            .unwrap();
        loop {
            let state = window.snapshots.borrow_and_update();
            let Screen::Workspace {
                folder,
                status,
                document: Some(document),
                presence: Some(presence),
                files,
                connection_problem: None,
                ..
            } = &state.screen
            else {
                panic!("reopening the current workspace withdrew the live window");
            };
            assert_eq!(folder, &workspace);
            assert_eq!(*status, TRUSTED_STATUS);
            assert_eq!(document.file_attachment, attachment);
            assert_eq!(presence.attachment, presence_attachment);
            if matches!(files, FilesScreen::Browse(_)) {
                break;
            }
            drop(state);
            window.snapshots.changed().await.unwrap();
        }
    })
    .await;
}
