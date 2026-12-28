use super::*;
use cate_client::{DocumentConnectionState, TrustState};
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_model::{
    Batch, CanvasId, ClientId, DockId, NodeId, Operation, Panel, PanelKind, PlacementTarget, Rect,
    WindowId,
};
use cate_protocol::{ClientDeclaration, external_api::TerminalResource, file_rpc::FilePath};
use cate_test_support::ListedRuntime;
use rustix::process::{Pid, Signal, kill_process};
use std::time::Instant;

struct WarmWorkspace {
    folder: DesktopWorkspace,
    canvas: CanvasId,
    marker: &'static str,
    terminals: Vec<PanelId>,
    document: cate_model::Document,
    engine: ListedRuntime,
}

async fn seed_mixed_workspace(
    fixture: &TestRun,
    data: &Path,
    name: &'static str,
    marker: &'static str,
    device_key: u8,
) -> WarmWorkspace {
    let path = fixture.root().join(name);
    fs::create_dir(&path).unwrap();
    for index in 0..200 {
        fs::write(
            path.join(format!("file-{index}.ts")),
            format!(
                "// transition {name}\n{}",
                "const value = 123;\n".repeat(200)
            ),
        )
        .unwrap();
    }
    let paths = WorkspacePaths::new(&path, &DataPaths::new(data).unwrap()).unwrap();
    let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject a compatible fixture engine");
    let shell = format!("--shell-arg=printf '%s\\n' '{marker}'; IFS= read -r line");
    let mut command = Command::new(engine);
    command
        .env_clear()
        .arg("serve")
        .arg(paths.workspace())
        .arg("--data-root")
        .arg(paths.data_root())
        .args(["--shell", "/bin/sh", "--shell-home"])
        .arg(fixture.root())
        .args(["--shell-arg=-c", &shell])
        .current_dir(fixture.root());
    let mut engine = ListedRuntime::start(paths.data_root(), paths.workspace(), &mut command)
        .await
        .unwrap();
    let ready = engine.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());

    let mut client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new(format!("transition-seed-{device_key}")).unwrap()),
        paths.socket(),
        ClientDeclaration {
            kind: Default::default(),
            public_key: vec![device_key],
            name: format!("transition seed {name}"),
            features: vec![],
        },
    );
    client.enable_trust().unwrap();
    while client.session().core().state() != DocumentConnectionState::Live
        || client.session().trust().unwrap().state() != TrustState::AwaitingDecision
    {
        client.step().await.unwrap();
    }
    client.decide_trust(true).unwrap();
    while !client.session().workspace_ready()
        || client.session().trust().unwrap().state() != TrustState::Trusted
    {
        client.step().await.unwrap();
    }

    let canvas = CanvasId::new("transition-canvas").unwrap();
    let mut operations = vec![Operation::CreatePanel {
        id: PanelId::new("transition-canvas-owner").unwrap(),
        panel: Panel {
            kind: PanelKind::Canvas,
            title: format!("Transition {name}"),
            canvas: Some(canvas.clone()),
            worktree: None,
            fields: Default::default(),
        },
        target: PlacementTarget::window(WindowId::main()),
    }];
    let mut terminals = Vec::new();
    for (prefix, kind, count) in [
        ("terminal", PanelKind::Terminal, 8),
        ("editor", PanelKind::Editor, 6),
        ("browser", PanelKind::Browser, 3),
    ] {
        for index in 0..count {
            let id = PanelId::new(format!("{prefix}-{index}")).unwrap();
            let position = operations.len() - 1;
            let fields = if kind == PanelKind::Editor {
                BTreeMap::from([(
                    "filePath".into(),
                    serde_json::to_value(FilePath::Utf8(format!("file-{index}.ts"))).unwrap(),
                )])
            } else {
                BTreeMap::new()
            };
            if kind == PanelKind::Terminal {
                terminals.push(id.clone());
            }
            operations.push(Operation::CreatePanel {
                id,
                panel: Panel {
                    kind,
                    title: format!("{name} {prefix} {index}"),
                    canvas: None,
                    worktree: None,
                    fields,
                },
                target: PlacementTarget::CanvasNode {
                    canvas: canvas.clone(),
                    node: NodeId::new(format!("{prefix}-node-{index}")).unwrap(),
                    stack: DockId::new(format!("{prefix}-stack-{index}")).unwrap(),
                    rect: Rect {
                        x: 20.0 + (position % 4) as f64 * 640.0,
                        y: 20.0 + (position / 4) as f64 * 440.0,
                        width: 600.0,
                        height: 400.0,
                    },
                },
            });
        }
    }
    client
        .submit(Batch {
            operations,
            discard: Default::default(),
        })
        .unwrap();
    let document = loop {
        let core = client.session().core();
        assert!(core.issue().is_none(), "{:?}", core.issue());
        if let Some(state) = core.projection().map(|projection| projection.confirmed())
            && state
                .document
                .canvases
                .get(&canvas)
                .is_some_and(|canvas| canvas.nodes.len() == 17)
        {
            break state.document.clone();
        }
        client.step().await.unwrap();
    };
    client.stop();
    WarmWorkspace {
        folder: DesktopWorkspace::Local(paths.workspace().to_owned()),
        canvas,
        marker,
        terminals,
        document,
        engine,
    }
}

async fn observe_warm_workspace(
    snapshots: &mut watch::Receiver<Snapshot>,
    workspace: &WarmWorkspace,
) -> BTreeMap<PanelId, TerminalResource> {
    let retained = snapshots
        .wait_for(|snapshot| {
            let Screen::Workspace {
                folder,
                document,
                terminals,
                connection_problem,
                ..
            } = &snapshot.screen
            else {
                return false;
            };
            if folder != &workspace.folder {
                return false;
            }
            assert!(connection_problem.is_none());
            document.is_some()
                && workspace.terminals.iter().all(|id| {
                    let Some(pane) = terminals.get(id) else {
                        return false;
                    };
                    let Some(frame) = pane.frame.as_ref() else {
                        return false;
                    };
                    let text: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
                    pane.writable && pane.resource().is_some() && text.contains(workspace.marker)
                })
        })
        .await
        .unwrap();
    let Screen::Workspace {
        document: Some(document),
        terminals,
        ..
    } = &retained.screen
    else {
        unreachable!();
    };
    assert_eq!(document.document.as_ref(), &workspace.document);
    let canvas = &document.document.canvases[&workspace.canvas];
    assert_eq!(canvas.nodes.len(), 17);
    for (kind, count) in [
        (PanelKind::Terminal, 8),
        (PanelKind::Editor, 6),
        (PanelKind::Browser, 3),
    ] {
        assert_eq!(
            document
                .document
                .panels
                .values()
                .filter(|panel| panel.kind == kind)
                .count(),
            count
        );
    }
    workspace
        .terminals
        .iter()
        .map(|id| (id.clone(), terminals[id].resource().unwrap()))
        .collect()
}

#[tokio::test]
async fn warm_switches_of_two_mixed_workspaces_preserve_all_sixteen_native_ptys() {
    tokio::time::timeout(Duration::from_secs(90), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let data = fixture.root().join("d");
        let workspaces = [
            seed_mixed_workspace(&fixture, &data, "first", "transition-first-ready", 111).await,
            seed_mixed_workspace(&fixture, &data, "second", "transition-second-ready", 112).await,
        ];
        let engines = fixture.root().join("engines");
        prepare_private_directory(&engines).unwrap();
        let (signer, _) = SigningKey::generate().unwrap();
        let mut device = DesktopDevice::open(DesktopDeviceConfig {
            data_root: data,
            engine_root: engines,
            release_key: *signer.public_key(),
            client_name: "warm workspace transition fixture".into(),
            client_features: Vec::new(),
            idle_grace: Duration::from_secs(5),
            feed: None,
            bundled_engine: None,
        }).await.unwrap();
        let (requests, incoming) = mpsc::channel(8);
        let (canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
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
            ssh_prompts: fixture.root().to_owned().into(),
            ssh_scope: None,
            ssh_releases: None,
            computer: Default::default(),
            exports: None,
            updates,
            closing,
            quit_blockers: Default::default(),
        };
        let actions = async {
            snapshots.wait_for(|state| matches!(state.screen, Screen::Welcome)).await.unwrap();
            let demand = |workspace: &WarmWorkspace| {
                canvas.send_replace(CanvasDemand {
                    folder: Some(workspace.folder.clone()),
                    terminals: workspace.terminals.clone(),
                    ..Default::default()
                });
            };
            let mut retained = Vec::new();
            for (index, workspace) in workspaces.iter().enumerate() {
                let DesktopWorkspace::Local(folder) = &workspace.folder else { unreachable!() };
                demand(workspace);
                if index > 0 {
                    requests.send(Request::Back).await.unwrap();
                }
                requests.send(Request::Open(folder.clone())).await.unwrap();
                retained.push(tokio::time::timeout(Duration::from_secs(25),
                    observe_warm_workspace(&mut snapshots, workspace)).await
                    .unwrap_or_else(|_| panic!("all eight PTYs in workspace {} must become writable before measuring a warm switch", folder.display())));
            }
            let mut times = Vec::new();
            for step in 0..8 {
                let index = step % 2;
                let workspace = &workspaces[index];
                let started = Instant::now();
                demand(workspace);
                // The sidebar sends Back, then opens the selected saved workspace.
                requests.send(Request::Back).await.unwrap();
                requests.send(Request::OpenSaved(workspace.folder.clone()))
                    .await.unwrap();
                let observed = tokio::time::timeout(Duration::from_secs(15),
                    observe_warm_workspace(&mut snapshots, workspace)).await
                    .unwrap_or_else(|_| panic!("native worker did not restore all eight PTYs on warm switch {step}"));
                assert_eq!(observed, retained[index], "warm switch {step} replaced a native PTY");
                let elapsed = started.elapsed();
                assert!(elapsed < Duration::from_secs(15));
                times.push(elapsed.as_secs_f64() * 1000.0);
            }
            eprintln!("workspace warm-switch ms, 34 panels and 16 original PTYs: {times:?}");
            shutdown.send_replace(true);
        };
        let (workspaces_result, ()) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
        workspaces_result.unwrap();
        assert!(device.finish_exit().await.unwrap().is_empty());
        for mut workspace in workspaces {
            let pid = Pid::from_raw(workspace.engine.id().try_into().unwrap()).unwrap();
            kill_process(pid, Signal::TERM).unwrap();
            assert!(workspace.engine.wait().await.unwrap().success());
        }
    }).await.expect("isolated workspace transition fixture exceeded its deadline");
}
