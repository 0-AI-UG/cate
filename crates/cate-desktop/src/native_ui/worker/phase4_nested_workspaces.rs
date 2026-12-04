use super::{phase2_desktop_app_opening::open_after_trust, *};

struct OverlapRun {
    active: WorkspacePaths,
    blocked: DesktopWorkspace,
    refusal: Snapshot,
    after_action: Snapshot,
    same_runtime: bool,
    opened_from_active: bool,
}

async fn request_overlap(enclosing: bool) -> OverlapRun {
    tokio::time::timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let active_path = fixture.root().join("enclosing/active");
        let child_path = active_path.join("packages/app");
        fs::create_dir_all(&child_path).unwrap();
        let requested = if enclosing {
            active_path.parent().unwrap().canonicalize().unwrap()
        } else {
            child_path.canonicalize().unwrap()
        };
        let blocked = DesktopWorkspace::Local(requested.clone());
        let data_root = fixture.root().join("d");
        let data = DataPaths::new(&data_root).unwrap();
        let active = WorkspacePaths::new(&active_path, &data).unwrap();
        let blocked_paths = WorkspacePaths::new(&requested, &data).unwrap();
        let original = DesktopWorkspace::Local(active.workspace().to_owned());
        let mut device = fixture_device(fixture.root(), data_root).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_drafts, drafts) = watch::channel(None);
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner {
            incoming,
            demanded_canvas,
            presence_input: watch::channel(None).1,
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
        let actions = async {
            snapshots
                .wait_for(|state| matches!(state.screen, Screen::Welcome))
                .await
                .unwrap();
            open_after_trust(&requests, &mut snapshots, active_path, None, true).await;
            let epoch = synchronized_epoch(&snapshots.borrow(), &original).unwrap();
            assert!(active.socket().exists());
            requests.send(Request::Open(requested.clone())).await.unwrap();
            let active_request = tokio::time::timeout(
                Duration::from_secs(2),
                wait_for_refusal(&mut snapshots, &blocked),
            )
            .await
            .ok();
            let opened_from_active = active_request.is_some();
            let refusal = if let Some(refusal) = active_request {
                refusal
            } else {
                assert_eq!(
                    synchronized_epoch(&snapshots.borrow(), &original),
                    Some(epoch.clone()),
                    "the active window should still show the same workspace if it did not handle Open"
                );
                // Drive the same request through Welcome to observe native overlap
                // presentation even when the active window drops Open.
                requests.send(Request::Back).await.unwrap();
                snapshots
                    .wait_for(|state| matches!(state.screen, Screen::Welcome))
                    .await
                    .unwrap();
                requests.send(Request::Open(requested)).await.unwrap();
                wait_for_refusal(&mut snapshots, &blocked).await
            };
            assert!(!blocked_paths.socket().exists());
            assert!(active.socket().exists());

            let after_action = if enclosing {
                requests
                    .send(Request::SavedWorkspace(
                        blocked.clone(),
                        SavedWorkspaceAction::Close,
                    ))
                    .await
                    .unwrap();
                snapshots
                    .wait_for(|state| {
                        !state.history.listed.contains(&blocked)
                            && (synchronized_epoch(state, &original).is_some()
                                || matches!(state.screen, Screen::Welcome)
                                    && state.notice != refusal.notice)
                    })
                    .await
                    .unwrap()
                    .clone()
            } else {
                requests
                    .send(Request::SavedWorkspace(
                        original.clone(),
                        SavedWorkspaceAction::Open,
                    ))
                    .await
                    .unwrap();
                snapshots
                    .wait_for(|state| synchronized_epoch(state, &original).is_some())
                    .await
                    .unwrap()
                    .clone()
            };
            let same_runtime = synchronized_epoch(&after_action, &original)
                .is_some_and(|new_epoch| new_epoch == epoch);
            assert!(active.socket().exists());
            shutdown.send_replace(true);
            OverlapRun {
                active,
                blocked,
                refusal,
                after_action,
                same_runtime,
                opened_from_active,
            }
        };
        let (drive, observed) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
        drive.unwrap();
        for mut child in device.finish_exit().await.unwrap() {
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
            }
            child.wait().unwrap();
        }
        observed
    })
    .await
    .expect("nested workspace native worker did not finish")
}

async fn wait_for_refusal(
    snapshots: &mut watch::Receiver<Snapshot>,
    blocked: &DesktopWorkspace,
) -> Snapshot {
    snapshots
        .wait_for(|state| match &state.screen {
            Screen::OpeningFailed { folder, .. } => folder == blocked,
            Screen::Welcome => state.notice.is_some(),
            _ => false,
        })
        .await
        .unwrap()
        .clone()
}

fn synchronized_epoch(snapshot: &Snapshot, expected: &DesktopWorkspace) -> Option<EpochId> {
    let Screen::Workspace {
        folder,
        document: Some(document),
        connection_problem: None,
        ..
    } = &snapshot.screen
    else {
        return None;
    };
    (folder == expected)
        .then(|| document.layout.as_ref().map(|layout| layout.epoch.clone()))
        .flatten()
}

fn message(refusal: &Snapshot) -> String {
    match &refusal.screen {
        Screen::OpeningFailed { problem, .. } => {
            crate::native_ui::connection_problem::describe(problem).message
        }
        _ => refusal.notice.clone().unwrap_or_default(),
    }
}

#[tokio::test]
#[ignore = "gap: nested-workspace-inner-entry-and-switch"]
async fn an_inner_workspace_explains_the_active_parent_and_stays_listed_when_switching_back() {
    let run = request_overlap(false).await;
    assert!(
        run.same_runtime,
        "switching must reopen the original live runtime"
    );
    let expected = format!(
        "is inside the workspace {}, which is already running",
        run.active.workspace().display()
    );
    assert!(
        run.opened_from_active
            && message(&run.refusal).contains(&expected)
            && run.refusal.history.listed.contains(&run.blocked)
            && run.after_action.history.listed.contains(&run.blocked),
        "expected the inner entry to remain listed with {expected:?}; opened from active={}, notice={:?}, rows before={:?}, rows after={:?}",
        run.opened_from_active,
        message(&run.refusal),
        run.refusal.history.listed,
        run.after_action.history.listed,
    );
}

#[tokio::test]
#[ignore = "gap: nested-workspace-enclosing-entry-and-close"]
async fn an_enclosing_workspace_can_be_closed_without_removing_the_active_child() {
    let run = request_overlap(true).await;
    let expected = format!(
        "contains the workspace {}",
        run.active.workspace().display()
    );
    assert_eq!(
        run.after_action.history.listed,
        [DesktopWorkspace::Local(run.active.workspace().to_owned())]
    );
    assert!(
        run.opened_from_active
            && message(&run.refusal).contains(&expected)
            && run.refusal.history.listed.contains(&run.blocked)
            && run.after_action.notice.is_none(),
        "expected a listed enclosing entry and a successful close; opened from active={}, notice={:?}, rows before={:?}, close notice={:?}",
        run.opened_from_active,
        message(&run.refusal),
        run.refusal.history.listed,
        run.after_action.notice,
    );
}
