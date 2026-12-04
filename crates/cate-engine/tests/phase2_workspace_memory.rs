#![cfg(unix)]

use cate_client::{DocumentConnectionState, TrustState};
use cate_desktop::{DesktopDevice, DesktopDeviceConfig, DesktopWorkspace};
use cate_foundation::{
    SigningKey,
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory,
};
use cate_model::{
    Batch, CanvasId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_test_support::{FixtureProcess, TestRun};
use rustix::process::{Pid, Signal, kill_process};
use std::{fs, path::Path, process::Command, time::Duration};
use tokio::time::{sleep, timeout};

fn resident_memory(pid: u32) -> u64 {
    let output = Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "rss="])
        .env_clear()
        .output()
        .unwrap();
    assert!(output.status.success(), "fixture PID {pid} is unavailable");
    let kb: u64 = String::from_utf8(output.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(kb > 0, "fixture PID {pid} reported empty RSS");
    kb
}

async fn sample(stage: &str, runtimes: &[FixtureProcess]) {
    let pids: Vec<_> = runtimes.iter().map(FixtureProcess::id).collect();
    let mut samples = Vec::new();
    for index in 0..5 {
        samples.push((
            resident_memory(std::process::id()),
            pids.iter()
                .copied()
                .map(resident_memory)
                .collect::<Vec<_>>(),
        ));
        if index < 4 {
            sleep(Duration::from_millis(500)).await;
        }
    }
    println!("{stage}: RSS KiB (desktop controller, per-workspace engines) {samples:?}");
}

async fn start_runtime(root: &Path, data: &DataPaths) -> FixtureProcess {
    let paths = WorkspacePaths::new(root, data).unwrap();
    let mut runtime = FixtureProcess::spawn(
        Command::new(env!("CARGO_BIN_EXE_cate-engine"))
            .env_clear()
            .args(["serve"])
            .arg(paths.workspace())
            .arg("--data-root")
            .arg(paths.data_root()),
    )
    .unwrap();
    let ready = runtime.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());
    runtime
}

#[tokio::test]
async fn ten_opened_workspace_runtimes_have_individual_resident_memory_samples() {
    timeout(Duration::from_secs(85), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let data = DataPaths::new(&fixture.root().join("d")).unwrap();
        let engines = fixture.root().join("engines");
        prepare_private_directory(&engines).unwrap();
        let (signer, _) = SigningKey::generate().unwrap();
        let mut desktop = DesktopDevice::open(DesktopDeviceConfig {
            data_root: data.root.clone(),
            engine_root: engines,
            release_key: *signer.public_key(),
            client_name: "Workspace RAM fixture".into(),
            client_features: Vec::new(),
            idle_grace: Duration::from_secs(30),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let mut runtimes = Vec::new();
        let mut opened = Vec::new();
        let mut selected = None;
        sample("shell-controller-only", &runtimes).await;
        for index in 1..=10 {
            drop(selected.take());
            let root = fixture.root().join(format!("project-{index}"));
            fs::create_dir(&root).unwrap();
            let root = root.canonicalize().unwrap();
            runtimes.push(start_runtime(&root, &data).await);
            let workspaces = desktop.workspaces();
            let mut workspace = workspaces.open(&root).await.unwrap();
            loop {
                let client = workspace.client_mut().unwrap();
                match client.session().trust().unwrap().state() {
                    TrustState::AwaitingDecision
                        if client.session().core().state() == DocumentConnectionState::Live =>
                    {
                        client.decide_trust(true).unwrap();
                    }
                    TrustState::Trusted if client.session().workspace_ready() => break,
                    _ => {}
                }
                workspace.step(workspaces.host()).await.unwrap();
            }

            let canvas = CanvasId::new("memory-canvas").unwrap();
            let canvas_panel = PanelId::new("memory-canvas-panel").unwrap();
            workspace
                .client_mut()
                .unwrap()
                .submit(Batch {
                    operations: vec![Operation::CreatePanel {
                        id: canvas_panel.clone(),
                        panel: Panel {
                            kind: PanelKind::Canvas,
                            title: format!("Workspace {index}"),
                            canvas: Some(canvas.clone()),
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: DockId::new("memory-dock").unwrap(),
                        },
                    }],
                    discard: Default::default(),
                })
                .unwrap();
            loop {
                let projection = workspace
                    .client()
                    .unwrap()
                    .session()
                    .core()
                    .projection()
                    .unwrap();
                let document = &projection.confirmed().document;
                if document.panels.contains_key(&canvas_panel) {
                    assert!(document.canvases[&canvas].nodes.is_empty());
                    break;
                }
                workspace.step(workspaces.host()).await.unwrap();
            }
            opened.push(DesktopWorkspace::Local(root));
            assert_eq!(workspaces.history().list().await.unwrap().sidebar, opened);
            selected = Some(workspace);
            if matches!(index, 1 | 5 | 10) {
                sample(&format!("{index}-empty-workspaces"), &runtimes).await;
            }
        }

        sleep(Duration::from_secs(20)).await;
        sample("10-workspaces-idle-20s", &runtimes).await;
        assert_eq!(
            desktop.workspaces().history().list().await.unwrap().sidebar,
            opened
        );
        drop(selected);
        assert!(desktop.finish_exit().await.unwrap().is_empty());
        for mut runtime in runtimes {
            let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
            kill_process(pid, Signal::TERM).unwrap();
            assert!(runtime.wait().await.unwrap().success());
        }
    })
    .await
    .expect("isolated workspace RSS workload exceeded its deadline");
}
