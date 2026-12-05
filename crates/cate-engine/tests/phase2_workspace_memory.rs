#![cfg(unix)]

use cate_client::{DocumentConnectionState, EditorCommand, EditorFailure, EditorValue, TrustState};
use cate_desktop::{DesktopDevice, DesktopDeviceConfig, DesktopWorkspace, LocalReconnectSession};
use cate_foundation::{
    SigningKey,
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory,
};
use cate_model::{
    Batch, CanvasId, DockId, NodeId, Operation, Panel, PanelId, PanelKind, PlacementTarget, Rect,
    WindowId,
};
use cate_protocol::{
    RpcErrorCode,
    file_rpc::{FilePath, text},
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

async fn open_device(root: &Path, data: &DataPaths) -> DesktopDevice {
    let engines = root.join("engines");
    prepare_private_directory(&engines).unwrap();
    let (signer, _) = SigningKey::generate().unwrap();
    DesktopDevice::open(DesktopDeviceConfig {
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
    .unwrap()
}

async fn wait_for_trusted_workspace(client: &mut LocalReconnectSession) {
    loop {
        match client.session().trust().unwrap().state() {
            TrustState::AwaitingDecision
                if client.session().core().state() == DocumentConnectionState::Live =>
            {
                client.decide_trust(true).unwrap();
            }
            TrustState::Trusted if client.session().workspace_ready() => break,
            _ => {}
        }
        client.step().await.unwrap();
    }
}

#[tokio::test]
async fn ten_opened_workspace_runtimes_have_individual_resident_memory_samples() {
    timeout(Duration::from_secs(85), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let data = DataPaths::new(&fixture.root().join("d")).unwrap();
        let mut desktop = open_device(fixture.root(), &data).await;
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
            wait_for_trusted_workspace(workspace.client_mut().unwrap()).await;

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

async fn apply_document(client: &mut LocalReconnectSession, operations: Vec<Operation>) {
    let next_sequence = client
        .session()
        .core()
        .projection()
        .unwrap()
        .confirmed()
        .sequence
        + 1;
    client
        .submit(Batch {
            operations,
            discard: Default::default(),
        })
        .unwrap();
    loop {
        let confirmed = client.session().core().projection().unwrap().confirmed();
        if confirmed.sequence == next_sequence {
            break;
        }
        client.step().await.unwrap();
    }
}

async fn editor_command(client: &mut LocalReconnectSession, command: EditorCommand) -> EditorValue {
    timeout(Duration::from_secs(8), async {
        loop {
            client
                .submit_editor(cate_desktop::FilesView::new(1), command.clone())
                .unwrap();
            let outcome = loop {
                if let Some(result) = client.take_editor_result(cate_desktop::FilesView::new(1)) {
                    break result.outcome;
                }
                client.step().await.unwrap();
            };
            match outcome {
                Ok(value) => return value,
                Err(EditorFailure::Remote(error))
                    if error.code == RpcErrorCode::Conflict
                        && error.message == "text owner busy" =>
                {
                    sleep(Duration::from_millis(10)).await;
                }
                Err(error) => panic!("Editor operation failed: {error:?}"),
            }
        }
    })
    .await
    .expect("Editor owner did not admit its command within eight seconds")
}

async fn verify_editor_text(
    client: &mut LocalReconnectSession,
    path: &FilePath,
    expected: &str,
) -> text::Head {
    let EditorValue::Head(head) = editor_command(
        client,
        EditorCommand::Open(text::Open { path: path.clone() }),
    )
    .await
    else {
        panic!("Editor open did not select a buffer for {path:?}");
    };
    let EditorValue::Capture(snapshot) = editor_command(
        client,
        EditorCommand::Capture(text::Buffer {
            buffer: head.buffer,
        }),
    )
    .await
    else {
        panic!("Editor capture did not return the contents of {path:?}");
    };
    assert_eq!(snapshot.text.len(), expected.len());
    assert_eq!(snapshot.text, expected, "contents differed for {path:?}");
    head
}

#[tokio::test]
async fn five_large_editor_buffers_are_sampled_then_closed_and_reopened_from_disk() {
    timeout(Duration::from_secs(60), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let data = DataPaths::new(&fixture.root().join("d")).unwrap();
        let mut desktop = open_device(fixture.root(), &data).await;
        sample("shell-controller-only", &[]).await;

        let root = fixture.root().join("editor-memory");
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let mut runtime = start_runtime(&root, &data).await;
        let mut selection = desktop.workspaces().open(&root).await.unwrap();
        let client = selection.client_mut().unwrap();
        wait_for_trusted_workspace(client).await;

        let canvas = CanvasId::new("editor-memory-canvas").unwrap();
        apply_document(
            client,
            vec![Operation::CreatePanel {
                id: PanelId::new("editor-memory-host").unwrap(),
                panel: Panel {
                    kind: PanelKind::Canvas,
                    title: "Editor memory".into(),
                    canvas: Some(canvas.clone()),
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("editor-memory-dock").unwrap(),
                },
            }],
        )
        .await;
        sample("empty-workspace", std::slice::from_ref(&runtime)).await;

        let mut editors = Vec::new();
        for index in 0..5 {
            let name = format!("sample-{index}.ts");
            let contents: String = (0..4000)
                .map(|line| format!("export const value{line} = {line}\n"))
                .collect();
            fs::write(root.join(&name), &contents).unwrap();
            let path = FilePath::Utf8(name.clone());
            let panel = PanelId::new(format!("memory-editor-{index}")).unwrap();
            apply_document(
                client,
                vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Editor,
                        title: name,
                        canvas: None,
                        worktree: None,
                        fields: [("filePath".into(), serde_json::to_value(&path).unwrap())].into(),
                    },
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: NodeId::new(format!("memory-node-{index}")).unwrap(),
                        stack: DockId::new(format!("memory-stack-{index}")).unwrap(),
                        rect: Rect {
                            x: 40.0 + f64::from(index) * 100.0,
                            y: 40.0,
                            width: 600.0,
                            height: 500.0,
                        },
                    },
                }],
            )
            .await;
            println!("Open and verify all 4000 lines of {path:?}");
            let text = verify_editor_text(client, &path, &contents).await;
            assert_eq!(contents.lines().count(), 4000);
            editors.push((panel, path, text));
            if index == 0 {
                sample("one-editor-4000-lines", std::slice::from_ref(&runtime)).await;
            }
        }
        sample("five-editors-20000-lines", std::slice::from_ref(&runtime)).await;

        for (_, _, head) in &editors {
            assert!(matches!(
                editor_command(
                    client,
                    EditorCommand::Close(text::Close {
                        buffer: head.buffer,
                        expected: head.version.clone(),
                    }),
                )
                .await,
                EditorValue::Closed
            ));
        }
        apply_document(
            client,
            editors
                .iter()
                .map(|(panel, _, _)| Operation::RemovePanel { id: panel.clone() })
                .collect(),
        )
        .await;
        let document = &client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .document;
        assert!(document.canvases[&canvas].nodes.is_empty());
        assert!(
            editors
                .iter()
                .all(|(panel, _, _)| !document.panels.contains_key(panel))
        );
        sample("after-editor-close", std::slice::from_ref(&runtime)).await;

        let replacement = "// Updated after all Editor buffers closed\n";
        fs::write(root.join("sample-0.ts"), replacement).unwrap();
        verify_editor_text(client, &editors[0].1, replacement).await;
        sample("one-editor-reopened", std::slice::from_ref(&runtime)).await;
        drop(selection);
        assert!(desktop.finish_exit().await.unwrap().is_empty());
        let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
        kill_process(pid, Signal::TERM).unwrap();
        assert!(runtime.wait().await.unwrap().success());
    })
    .await
    .expect("isolated Editor RSS workload exceeded its deadline");
}
