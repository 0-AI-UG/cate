use super::*;
use cate_desktop::DesktopDeviceConfig;
use cate_foundation::{
    SigningKey,
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory,
};
use cate_test_support::{ListedRuntime, TestRun};
use rustix::process::{Pid, Signal, kill_process};
use std::{fs, path::Path, process::Command, time::Duration};

#[path = "phase2_workspace_opening.rs"]
mod phase2_workspace_opening;
#[path = "phase2_workspace_trust_observers.rs"]
mod phase2_workspace_trust_observers;

pub(super) async fn start_fixture_runtime(
    root: &Path,
    project: &Path,
    data: &Path,
) -> ListedRuntime {
    start_fixture_runtime_with(root, project, data, &[]).await
}

pub(super) async fn start_fixture_runtime_with(
    root: &Path,
    project: &Path,
    data: &Path,
    options: &[&std::ffi::OsStr],
) -> ListedRuntime {
    let paths = WorkspacePaths::new(project, &DataPaths::new(data).unwrap()).unwrap();
    let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject a fixture engine");
    let mut command = Command::new(engine);
    command
        .arg("serve")
        .arg(paths.workspace())
        .arg("--data-root")
        .arg(paths.data_root())
        .args(options)
        .env("HOME", root.join("home"))
        .current_dir(root);
    let mut runtime = ListedRuntime::start(paths.data_root(), paths.workspace(), &mut command)
        .await
        .unwrap();
    let ready = runtime.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());
    runtime
}

pub(in crate::native_ui::worker) async fn open_after_trust(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    path: PathBuf,
    previous_prompt: Option<u64>,
    trust: bool,
) -> u64 {
    let path = path.canonicalize().unwrap();
    requests.send(Request::Open(path.clone())).await.unwrap();
    let workspace = DesktopWorkspace::Local(path);
    let request = {
        let prompt = snapshots
            .wait_for(|state| matches!(state.screen, Screen::Trust { .. }))
            .await
            .unwrap();
        let Screen::Trust { folder, request } = &prompt.screen else {
            unreachable!();
        };
        assert_eq!(folder, &workspace);
        // Its computer lists it; this device remembers it once it opened.
        assert!(!prompt.history.stored.contains(&workspace));
        *request
    };
    if let Some(previous) = previous_prompt {
        assert_ne!(previous, request);
        requests
            .send(Request::AnswerTrust {
                request: previous,
                trusted: !trust,
            })
            .await
            .unwrap();
    }
    requests
        .send(Request::AnswerTrust {
            request,
            trusted: trust,
        })
        .await
        .unwrap();
    // Legacy "Don't open": a declined workspace does not open.
    if !trust {
        let declined = snapshots
            .wait_for(|state| {
                !matches!(state.screen, Screen::Trust { .. } | Screen::Opening { .. })
            })
            .await
            .unwrap();
        assert!(matches!(declined.screen, Screen::Welcome));
        assert!(!declined.history.stored.contains(&workspace));
        return request;
    }
    let ready = snapshots
        .wait_for(|state| {
            matches!(
                &state.screen,
                Screen::Workspace {
                    document: Some(_),
                    ..
                }
            )
        })
        .await
        .unwrap();
    let Screen::Workspace {
        folder,
        status,
        connection_problem,
        ..
    } = &ready.screen
    else {
        unreachable!();
    };
    assert_eq!(folder, &workspace);
    assert_eq!(*status, TRUSTED_STATUS);
    assert!(connection_problem.is_none());
    assert!(ready.history.listed.contains(&workspace));
    request
}

#[tokio::test]
async fn each_workspace_opens_only_after_the_matching_trust_question_is_answered() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let first = fixture.root().join("first");
        let second = fixture.root().join("second");
        for workspace in [&first, &second] {
            fs::create_dir(workspace).unwrap();
        }
        let data = fixture.root().join("d");
        fs::create_dir(fixture.root().join("home")).unwrap();
        let runtimes = [
            start_fixture_runtime(fixture.root(), &first, &data).await,
            start_fixture_runtime(fixture.root(), &second, &data).await,
        ];
        let engine_root = fixture.root().join("unused-engines");
        prepare_private_directory(&engine_root).unwrap();
        let (signer, _) = SigningKey::generate().unwrap();
        let mut device = DesktopDevice::open(DesktopDeviceConfig {
            data_root: data,
            engine_root,
            release_key: *signer.public_key(),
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
        let (_drafts, drafts) = watch::channel(EditorDrafts::new());
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner {
            incoming,
            demanded_canvas,
            presence_input: watch::channel(None).1,
            drafts,
            editor_generation: 0,
            ssh_launcher: "/usr/bin/ssh".into(),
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
            let retired = open_after_trust(&requests, &mut snapshots, first, None, false).await;
            open_after_trust(&requests, &mut snapshots, second, Some(retired), true).await;
            requests.send(Request::Back).await.unwrap();
            snapshots
                .wait_for(|state| matches!(state.screen, Screen::Welcome))
                .await
                .unwrap();
            shutdown.send_replace(true);
        };
        let (workspaces, ()) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
        workspaces.unwrap();
        assert!(device.finish_exit().await.unwrap().is_empty());
        for mut runtime in runtimes {
            let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
            kill_process(pid, Signal::TERM).unwrap();
            assert!(runtime.wait().await.unwrap().success());
        }
    })
    .await
    .expect("desktop trust fixture exceeded its deadline");
}
