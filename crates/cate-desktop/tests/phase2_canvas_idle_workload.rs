#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_client::DocumentConnectionState;
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_foundation::{
    SigningKey,
    paths::{DataPaths, WorkspacePaths},
};
use cate_model::{
    Batch, CanvasId, ClientId, DockId, NodeId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, Rect,
};
use cate_protocol::{ClientDeclaration, file_rpc::FilePath};
use cate_test_support::{FixtureProcess, TestRun};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::time::timeout;

const NOTES: &str = "Signed idle editor fixture\nA stable local file.\n";
static CONSOLE_PROBE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn arrange_fixture(paths: &WorkspacePaths, mode: &str) -> usize {
    let mut client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new("realm-native-idle-fixture").unwrap()),
        paths.socket(),
        ClientDeclaration {
            public_key: vec![93; 32],
            name: "Signed idle fixture setup".into(),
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
    let document = &client
        .session()
        .core()
        .projection()
        .unwrap()
        .confirmed()
        .document;
    let mut operations = document
        .panels
        .iter()
        .filter(|(_, panel)| panel.kind == PanelKind::Surface)
        .map(|(id, _)| Operation::RemovePanel { id: id.clone() })
        .collect::<Vec<_>>();
    let canvas = CanvasId::new("fixture-canvas").unwrap();
    let layouts = [
        (
            "terminal",
            PanelKind::Terminal,
            "Idle Fixture Terminal",
            120.0,
            120.0,
            410.0,
            205.0,
        ),
        (
            "editor",
            PanelKind::Editor,
            "Idle Fixture Editor",
            120.0,
            355.0,
            440.0,
            240.0,
        ),
        (
            "surface",
            PanelKind::Surface,
            "Idle Fixture Surface",
            620.0,
            190.0,
            280.0,
            230.0,
        ),
        (
            "review",
            PanelKind::Review,
            "Idle Fixture Review",
            120.0,
            120.0,
            525.0,
            320.0,
        ),
    ];
    let mut planned = Vec::new();
    for (name, kind, title, x, y, width, height) in layouts {
        if name != mode && (mode != "mixed" || name == "review") {
            continue;
        }
        let label = format!("idle-fixture-{name}");
        let id = PanelId::new(&label).unwrap();
        planned.push((id.clone(), kind));
        let mut fields = std::collections::BTreeMap::new();
        if kind == PanelKind::Editor {
            fields.insert("filePath".into(), json!(FilePath::Utf8("notes.txt".into())));
        }
        operations.push(Operation::CreatePanel {
            id,
            panel: Panel {
                kind,
                title: title.into(),
                canvas: None,
                worktree: None,
                fields,
            },
            target: PlacementTarget::CanvasNode {
                canvas: canvas.clone(),
                node: NodeId::new(&label).unwrap(),
                stack: DockId::new(&label).unwrap(),
                rect: Rect {
                    x: if mode == "mixed" { x } else { 120.0 },
                    y: if mode == "mixed" { y } else { 120.0 },
                    width,
                    height,
                },
            },
        });
    }
    assert!(!planned.is_empty());
    client
        .submit(Batch {
            operations,
            discard: Default::default(),
        })
        .unwrap();
    timeout(Duration::from_secs(8), async {
        loop {
            let confirmed = &client
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .document;
            if confirmed.canvases[&canvas].nodes.len() == planned.len()
                && planned.iter().all(|(id, kind)| {
                    confirmed
                        .panels
                        .get(id)
                        .is_some_and(|panel| panel.kind == *kind)
                })
            {
                return;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    planned.len()
}

async fn run(mode: &str) -> Value {
    run_probe(mode, false).await
}

async fn run_probe(mode: &str, burst_pan: bool) -> Value {
    let _console = CONSOLE_PROBE.lock().await;
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    let workspace = root.join("Canvas Fixture");
    let seed =
        Command::new(env::var_os("CATE_NATIVE_FIXTURE_SEED").expect("inject matching seeder"))
            .env_clear()
            .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", root)
            .env("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE", &workspace)
            .args(["--ignored", "--exact", "seed_native_desktop_canvas_fixture"])
            .output()
            .unwrap();
    assert!(seed.status.success(), "private idle Canvas seed: {seed:?}");
    fs::write(workspace.join("notes.txt"), NOTES).unwrap();
    let data = DataPaths::new(&root.join("d")).unwrap();
    let paths = WorkspacePaths::new(&workspace, &data).unwrap();
    let mut engine = FixtureProcess::spawn(
        Command::new(env::var_os("CATE_NATIVE_FIXTURE_ENGINE").expect("inject matching engine"))
            .env_clear()
            .env("HOME", root)
            .env("PATH", "/usr/bin:/bin")
            .arg("serve")
            .arg(&workspace)
            .arg("--data-root")
            .arg(&data.root)
            .args(["--shell", "/bin/sh", "--shell-home"])
            .arg(root)
            .args([
                "--shell-arg=-c",
                "--shell-arg=printf '\\033[?25l\\033[48;2;232;27;97m%40s\\033[0m\\n' ' '; printf '%s\\n' \"$$\" >> \"$HOME/idle-pty-ready\"; exec /bin/sleep 120",
            ])
            .current_dir(root),
    )
    .unwrap();
    let ready = engine.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());
    assert_eq!(ready["socket"].as_str(), paths.socket().to_str());
    let panels = arrange_fixture(&paths, mode).await;

    let app = PathBuf::from(
        env::var_os("CATE_NATIVE_FIXTURE_IDLE_APP").expect("inject signed private Desktop"),
    );
    assert!(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "--deep"])
            .arg(&app)
            .status()
            .unwrap()
            .success()
    );
    fs::write(
        root.join("release-key.spki"),
        SigningKey::generate().unwrap().0.public_key(),
    )
    .unwrap();
    let probe = root.join("canvas-idle-probe");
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
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/e2e/native/canvas_idle_workload.swift"
        ))
        .arg("-o")
        .arg(&probe)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "idle Swift fixture: {}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let native = tokio::process::Command::new(probe)
        .arg(app.join("Contents/MacOS/cate-desktop"))
        .arg(root)
        .arg(&workspace)
        .arg(mode)
        .env(
            "CATE_NATIVE_FIXTURE_BURST_PAN",
            if burst_pan { "1" } else { "0" },
        )
        .output()
        .await
        .unwrap();
    assert!(
        native.status.success(),
        "signed idle Canvas fixture: {}\n{}",
        String::from_utf8_lossy(&native.stderr),
        fs::read_to_string(root.join("desktop.log")).unwrap_or_default()
    );
    let mut value: Value = serde_json::from_slice(&native.stdout).unwrap();
    value["confirmedPanels"] = json!(panels);
    println!("{value}");
    value
}

fn assert_profile(row: &Value, panels: &[&str], settle_ms: f64) {
    assert_eq!(row["mountedPanels"], json!(panels));
    assert_eq!(row["confirmedPanels"], panels.len());
    assert!(row["settlementMs"].as_f64().unwrap() >= settle_ms);
    assert!(row["canvasDeltaY"].as_f64().unwrap().abs() >= 8.0, "{row}");
    for key in ["idle", "active", "recovery"] {
        assert!(row[key]["durationMs"].as_f64().unwrap() >= 2000.0, "{row}");
    }
    let idle = row["idle"]["changedFrames"].as_u64().unwrap();
    let active = row["active"]["changedFrames"].as_u64().unwrap();
    let recovered = row["recovery"]["changedFrames"].as_u64().unwrap();
    assert!(active >= 8 && idle < active && recovered < active, "{row}");
    assert!(idle <= 8 && recovered <= 8, "{row}");
    assert!(
        row["active"]["desktopCPUMs"].as_f64().unwrap() > 0.0,
        "{row}"
    );
    assert_eq!(row["heldActiveCompleteFramesPreserved"], true);
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn settled_native_terminal_presentation_stays_quiet_until_physical_canvas_input() {
    let row = run("terminal").await;
    assert_eq!(row["verifiedTerminalProcess"], true);
    assert_eq!(row["verifiedTerminalPaint"], true);
    assert_profile(&row, &["terminal"], 4000.0);
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn settled_native_editor_presentation_stays_quiet_until_physical_canvas_input() {
    let row = run("editor").await;
    assert_eq!(row["verifiedEditorContents"], true);
    assert_profile(&row, &["editor"], 4000.0);
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn settled_native_surface_presentation_stays_quiet_until_physical_canvas_input() {
    let row = run("surface").await;
    assert_eq!(row["verifiedSurfaceChoices"], true);
    assert_profile(&row, &["surface"], 4000.0);
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn settled_native_review_with_empty_history_stays_quiet_until_physical_canvas_input() {
    let row = run("review").await;
    assert_eq!(row["verifiedEmptyReview"], true);
    assert_profile(&row, &["review"], 4000.0);
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn native_terminal_editor_and_surface_stay_quiet_on_one_canvas() {
    let row = run("mixed").await;
    assert_eq!(row["verifiedTerminalProcess"], true);
    assert_eq!(row["verifiedTerminalPaint"], true);
    assert_eq!(row["verifiedEditorContents"], true);
    assert_eq!(row["verifiedSurfaceChoices"], true);
    assert_profile(&row, &["terminal", "editor", "surface"], 5000.0);
}

#[tokio::test]
#[cfg_attr(
    not(feature = "signed-native-tests"),
    ignore = "requires the signed desktop fixture and the macOS console"
)]
async fn native_middle_pan_coalesces_input_and_leaves_no_changing_frames_after_release() {
    let row = run_probe("terminal", true).await;
    assert_eq!(row["confirmedPanels"], 1);
    assert_eq!(row["verifiedTerminalProcess"], true);
    assert_eq!(row["verifiedTerminalPaint"], true);
    assert_eq!(row["dispatchedBurstMoves"], 20);
    for (field, expected) in [
        ("heldDeltaX", 100.0),
        ("heldDeltaY", 40.0),
        ("releasedDeltaX", 110.0),
        ("releasedDeltaY", 50.0),
    ] {
        assert!(
            (row[field].as_f64().unwrap() - expected).abs() <= 3.0,
            "{field}: {row}"
        );
    }
    let changed = |key| row[key]["changedFrames"].as_u64().unwrap();
    assert!((1..20).contains(&changed("burst")), "{row}");
    assert_eq!(changed("idle"), 0, "{row}");
    assert_eq!(changed("settled"), 0, "{row}");
    assert!(changed("resumed") > 0, "{row}");
    assert!(row["settled"]["durationMs"].as_f64().unwrap() >= 700.0);
}
