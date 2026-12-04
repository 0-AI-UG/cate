#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_client::DocumentConnectionState;
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_foundation::{
    SigningKey,
    paths::{DataPaths, WorkspacePaths},
};
use cate_model::{
    Batch, CanvasId, ClientId, DockId, Document, NodeId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, Rect, WorktreeId, WorktreeStatus,
};
use cate_protocol::{
    ClientDeclaration,
    file_rpc::FilePath,
    repository_rpc::{CreateWorktreeRequest, LinkedCheckout},
};
use cate_test_support::{FixtureProcess, TestRun};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::time::{sleep, timeout};

const PANELS: usize = 20;
const POCKET_RING: [(f64, f64); 8] = [
    (0.0, 0.0),
    (650.0, 0.0),
    (1300.0, 0.0),
    (0.0, 650.0),
    (1300.0, 650.0),
    (0.0, 1300.0),
    (650.0, 1300.0),
    (1300.0, 1300.0),
];
static CONSOLE_PROBE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn git(root: &Path, home: &Path, args: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "isolated repository setup {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn document(client: &LocalReconnectSession) -> Option<&Document> {
    client
        .session()
        .core()
        .projection()
        .map(|view| &view.confirmed().document)
}

async fn until(client: &mut LocalReconnectSession, predicate: impl Fn(&Document) -> bool) {
    timeout(Duration::from_secs(8), async {
        while !document(client).is_some_and(&predicate) {
            client.step().await.unwrap();
        }
    })
    .await
    .expect("confirm the exact fixture document condition");
}

async fn fixture_canvas(
    paths: &WorkspacePaths,
    pocket: bool,
) -> (LocalReconnectSession, Vec<PanelId>) {
    let mut client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new("realm-territory-setup").unwrap()),
        paths.socket(),
        ClientDeclaration {
            public_key: vec![111; 32],
            name: "Worktree territory fixture".into(),
            features: vec!["canvas".into()],
        },
    );
    client.enable_trust().unwrap();
    timeout(Duration::from_secs(8), async {
        while client.session().core().state() != DocumentConnectionState::Live
            || !client.session().workspace_ready()
        {
            client.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    let initial = document(&client).unwrap();
    let canvas = CanvasId::new("fixture-canvas").unwrap();
    let mut operations = initial
        .panels
        .iter()
        .filter(|(_, panel)| panel.kind == PanelKind::Surface)
        .map(|(id, _)| Operation::RemovePanel { id: id.clone() })
        .collect::<Vec<_>>();
    let mut ids = Vec::new();
    let panel_count = if pocket { POCKET_RING.len() } else { PANELS };
    for index in 0..panel_count {
        let label = format!("territory-{:02}", index + 1);
        let id = PanelId::new(&label).unwrap();
        ids.push(id.clone());
        let rect = if pocket {
            let (x, y) = POCKET_RING[index];
            Rect {
                x,
                y,
                width: 200.0,
                height: 200.0,
            }
        } else {
            Rect {
                x: 60.0 + f64::from((index % 4) as u32) * 260.0,
                y: 60.0 + f64::from((index / 4) as u32) * 210.0,
                width: 188.0,
                height: 130.0,
            }
        };
        operations.push(Operation::CreatePanel {
            id,
            panel: Panel {
                kind: PanelKind::Terminal,
                title: format!("Territory T{:02}", index + 1),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::CanvasNode {
                canvas: canvas.clone(),
                node: NodeId::new(&label).unwrap(),
                stack: DockId::new(&label).unwrap(),
                rect,
            },
        });
    }
    client
        .submit(Batch {
            operations,
            discard: Default::default(),
        })
        .unwrap();
    until(&mut client, |document| {
        document.canvases[&canvas].nodes.len() == panel_count
    })
    .await;
    (client, ids)
}

async fn create_managed_groups(
    client: &mut LocalReconnectSession,
    workspace: &Path,
    head: &str,
    group_count: usize,
) -> Vec<WorktreeId> {
    let mut paths = Vec::new();
    for group in 1..=group_count {
        let created = client
            .repository_create_worktree(&CreateWorktreeRequest {
                name: format!("territory-{group}"),
                commit: head.into(),
            })
            .await
            .unwrap();
        let LinkedCheckout::Ready {
            path: FilePath::Utf8(path),
        } = created.checkout
        else {
            panic!("the actual managed checkout did not become ready");
        };
        let checkout = Path::new(&path).canonicalize().unwrap();
        assert!(checkout.starts_with(workspace.canonicalize().unwrap()));
        assert!(checkout.join(".git").is_file());
        assert_eq!(
            fs::read(checkout.join("worktree-origin.txt")).unwrap(),
            b"private terrain\n"
        );
        paths.push(path);
    }
    until(client, |document| {
        paths.iter().all(|path| {
            document
                .worktrees
                .values()
                .any(|tree| tree.path == *path && tree.status == WorktreeStatus::Ready)
        })
    })
    .await;
    let ready = document(client).unwrap();
    paths
        .iter()
        .map(|path| {
            ready
                .worktrees
                .iter()
                .find(|(_, info)| info.path == *path)
                .unwrap()
                .0
                .clone()
        })
        .collect()
}

async fn bind_groups(
    client: &mut LocalReconnectSession,
    ids: &[PanelId],
    bindings: &[Option<WorktreeId>],
) {
    assert_eq!(ids.len(), bindings.len());
    let operations = ids
        .iter()
        .zip(bindings)
        .filter_map(|(id, worktree)| {
            worktree.as_ref().map(|tree| Operation::SetPanelWorktree {
                id: id.clone(),
                worktree: Some(tree.clone()),
            })
        })
        .collect();
    client
        .submit(Batch {
            operations,
            discard: Default::default(),
        })
        .unwrap();
    until(client, |document| {
        ids.iter()
            .zip(bindings)
            .all(|(id, tree)| document.panels[id].worktree.as_ref() == tree.as_ref())
    })
    .await;
}

async fn wait_for_marker(root: &Path, name: &str, wait: Duration) -> bool {
    let path = root.join(name);
    timeout(wait, async {
        while !path.is_file() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .is_ok()
}

async fn publish_node_sweep(client: &mut LocalReconnectSession, root: &Path) -> bool {
    if !wait_for_marker(root, "node-sweep-ready", Duration::from_secs(12)).await {
        return false;
    }
    let canvas = CanvasId::new("fixture-canvas").unwrap();
    let node = NodeId::new("territory-10").unwrap();
    let panel = PanelId::new("territory-10").unwrap();
    let initial = document(client).unwrap();
    let origin = initial.canvases[&canvas].nodes[&node].rect;
    let worktree = initial.panels[&panel].worktree.clone().unwrap();
    for step in 0..=90 {
        let angle = f64::from(step) / 90.0 * std::f64::consts::TAU;
        let rect = if step == 90 {
            origin
        } else {
            Rect {
                x: origin.x + angle.cos() * 160.0,
                y: origin.y + angle.sin() * 130.0,
                ..origin
            }
        };
        client
            .submit(Batch {
                operations: vec![Operation::SetNodeRect {
                    canvas: canvas.clone(),
                    node: node.clone(),
                    rect,
                }],
                discard: Default::default(),
            })
            .unwrap();
        until(client, |document| {
            document.canvases[&canvas].nodes[&node].rect == rect
                && document.panels[&panel].worktree.as_ref() == Some(&worktree)
                && document.worktrees[&worktree].status == WorktreeStatus::Ready
        })
        .await;
        if !wait_for_marker(
            root,
            &format!("node-sweep-{step}-visible"),
            Duration::from_secs(4),
        )
        .await
        {
            return false;
        }
    }
    true
}

async fn launch(mode: &str) -> Value {
    let _console = CONSOLE_PROBE.lock().await;
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    let workspace = root.join("Canvas Fixture");
    let app =
        PathBuf::from(env::var_os("CATE_NATIVE_FIXTURE_TERRITORY_APP").expect("inject signed app"));
    assert!(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "--deep"])
            .arg(&app)
            .status()
            .unwrap()
            .success()
    );
    let seed = env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject matching seeder");
    assert!(
        Command::new(seed)
            .env_clear()
            .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", root)
            .env("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE", &workspace)
            .args(["--ignored", "--exact", "seed_native_desktop_canvas_fixture"])
            .status()
            .unwrap()
            .success()
    );
    fs::write(workspace.join("worktree-origin.txt"), b"private terrain\n").unwrap();
    git(&workspace, root, &["init", "-b", "main"]);
    git(&workspace, root, &["add", "--", "worktree-origin.txt"]);
    git(
        &workspace,
        root,
        &[
            "-c",
            "user.name=Territory Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-m",
            "Seed isolated worktree geometry",
            "--",
            "worktree-origin.txt",
        ],
    );
    let head = git(&workspace, root, &["rev-parse", "HEAD"]);
    let data = DataPaths::new(&root.join("d")).unwrap();
    let paths = WorkspacePaths::new(&workspace, &data).unwrap();
    let engine = env::var_os("CATE_NATIVE_FIXTURE_ENGINE").expect("inject matching engine");
    let mut engine = FixtureProcess::spawn(
        Command::new(engine).env_clear().env("PATH", "/usr/bin:/bin").env("HOME", root)
            .arg("serve").arg(&workspace).arg("--data-root").arg(&data.root)
            .args(["--shell", "/bin/sh", "--shell-home"]).arg(root)
            .args(["--shell-arg=-c",
                "--shell-arg=printf '\\033[48;2;232;27;97m%40s\\033[0m\\n' ' '; exec /bin/sleep 120"])
            .current_dir(root),
    ).unwrap();
    let ready = engine.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());
    assert_eq!(ready["socket"].as_str(), paths.socket().to_str());
    let pocket = mode == "pocket";
    let group_count = if pocket { 1 } else { 3 };
    let (mut client, ids) = fixture_canvas(&paths, pocket).await;
    let key = root.join("release-key.spki");
    fs::write(&key, SigningKey::generate().unwrap().0.public_key()).unwrap();

    let target = root.join("territory-probe");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/e2e/native");
    let compile = Command::new("/usr/bin/xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-parse-as-library",
            "-warnings-as-errors",
            "-module-cache-path",
        ])
        .arg(root.join("modules"))
        .arg(source.join("worktree_territory_profile.swift"))
        .arg("-o")
        .arg(&target)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "native Swift fixture: {}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let mut command = tokio::process::Command::new(target);
    command
        .arg(app.join("Contents/MacOS/cate-desktop"))
        .arg(root)
        .arg(key)
        .arg(&workspace)
        .arg(mode);
    let (output, setup) = tokio::join!(command.output(), async {
        if !wait_for_marker(root, "sampled-primary-canvas", Duration::from_secs(24)).await {
            return false;
        }
        let worktrees = create_managed_groups(&mut client, &workspace, &head, group_count).await;
        if pocket {
            bind_groups(&mut client, &ids[..1], &[Some(worktrees[0].clone())]).await;
            assert!(
                ids[1..]
                    .iter()
                    .all(|id| document(&client).unwrap().panels[id].worktree.is_none())
            );
            fs::write(root.join("isolated-territory-ready"), []).unwrap();
            if !wait_for_marker(root, "isolated-territory-sampled", Duration::from_secs(12)).await {
                return false;
            }
        }
        let bindings: Vec<_> = (0..ids.len())
            .map(|index| {
                if pocket {
                    Some(worktrees[0].clone())
                } else {
                    (index % 4)
                        .checked_sub(1)
                        .map(|group| worktrees[group].clone())
                }
            })
            .collect();
        bind_groups(&mut client, &ids, &bindings).await;
        fs::write(root.join("managed-territories-ready"), []).unwrap();
        mode != "node-moves" || publish_node_sweep(&mut client, root).await
    });
    let output = output.unwrap();
    assert!(
        output.status.success(),
        "native territory probe: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        fs::read_to_string(root.join("desktop.log")).unwrap_or_default()
    );
    assert!(
        setup,
        "signed Canvas setup and geometry synchronization must complete"
    );
    let mut value: Value = serde_json::from_slice(&output.stdout).unwrap();
    value["confirmedGroups"] = json!(group_count + 1);
    value["confirmedNodes"] = json!(ids.len());
    println!("{value}");
    value
}

#[tokio::test]
#[ignore = "gap: native-worktree-pocket-field"]
async fn a_ring_of_eight_managed_worktree_nodes_fills_its_enclosed_canvas_pocket() {
    let result = launch("pocket").await;
    assert_eq!(result["confirmedGroups"], 2);
    assert_eq!(result["confirmedNodes"], POCKET_RING.len());
    assert_eq!(result["mountedTerminals"], POCKET_RING.len());
    assert_eq!(result["changedPocketPixelsWithAnIsolatedPanel"], 0);
    assert_eq!(result["changedExteriorPixelsWithARing"], 0);
    assert!(result["sampledPocketPixels"].as_u64().unwrap() >= 16);
    assert!(
        result["changedPocketPixelsWithARing"].as_u64().unwrap() > 0,
        "the signed worktree ring must fill its enclosed background pocket: {result}"
    );
}

#[tokio::test]
async fn managed_worktree_panels_remain_mounted_when_the_native_canvas_pans_and_zooms() {
    let result = launch("gestures").await;
    assert_eq!(result["confirmedGroups"], 4);
    assert_eq!(result["confirmedNodes"], PANELS);
    assert!(result["mountedTerminals"].as_u64().unwrap() >= 5);
    assert!(result["canvasPanPoints"].as_f64().unwrap().abs() >= 8.0);
    assert!((result["canvasZoomWidthRatio"].as_f64().unwrap() - 1.0).abs() > 0.05);
}

#[tokio::test]
async fn managed_worktree_node_follows_ninety_published_positions_and_returns_to_origin() {
    let result = launch("node-moves").await;
    assert_eq!(result["confirmedGroups"], 4);
    assert!(result["mountedTerminals"].as_u64().unwrap() >= 5);
    assert_eq!(result["observedNodePositions"], 91);
}

#[tokio::test]
#[ignore = "gap: native-worktree-territory-field"]
async fn ready_managed_worktree_groups_color_the_native_canvas_behind_their_panels() {
    let result = launch("field").await;
    assert_eq!(result["confirmedGroups"], 4);
    assert!(result["mountedTerminals"].as_u64().unwrap() >= 5);
    assert!(result["sampledBackgroundPixels"].as_u64().unwrap() > 30);
    assert!(
        result["changedBackgroundPixels"].as_u64().unwrap() > 0,
        "ready worktree groups must add territory color between same-group Canvas nodes: {result}"
    );
}

#[tokio::test]
#[ignore = "gap: native-worktree-territory-display-scale"]
async fn worktree_territory_repaints_when_the_canvas_moves_between_display_scales() {
    let result = launch("display-scale").await;
    assert_eq!(result["confirmedGroups"], 4);
    assert!(result["mountedTerminals"].as_u64().unwrap() >= 5);
    assert!(result["sampledBackgroundPixels"].as_u64().unwrap() > 30);
    let scales = result["displayScales"].as_array().unwrap();
    assert_eq!(scales.len(), 3);
    assert_ne!(scales[0], scales[1]);
    assert_eq!(scales[0], scales[2]);
    for frame in [
        "changedBackgroundPixels",
        "changedBackgroundPixelsOnSecondDisplay",
        "changedBackgroundPixelsAfterReturning",
    ] {
        assert!(
            result[frame].as_u64().unwrap() > 0,
            "the managed corridor must be painted at the active display scale ({frame}): {result}"
        );
    }
}
