#![cfg(unix)]

use cate_client::{
    DocumentConnectionIssue, DocumentConnectionState, EditorCommand, EditorFailure, EditorValue,
    EditorWatchUpdate, FileBytes, PresenceView, TrustState,
};
use cate_desktop::{DocumentTransportError, LocalDocumentSession, LocalReconnectSession};
use cate_engine::{EngineConfig, PanelDocumentGuard};
use cate_model::{
    Batch, BrowserPanelState, CanvasId, ClientId, DockId, NodeId, Operation, Panel, PanelId,
    PanelKind, PlacementTarget, Rect, TextEdit, WindowId,
};
use cate_protocol::{
    ClientDeclaration, RpcError, RpcErrorCode,
    file_rpc::{
        CreateEntryRequest, FileEntryKind, FilePath, MoveEntryRequest, RemoveEntryRequest,
        search::{Search, SearchMatch, SearchMode},
        text,
    },
    presence_rpc::{Attention, PresenceSnapshot},
    runtime_rpc::{WorkspaceSettingChange, WorkspaceSettingsFeed},
    trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};

const WAIT: Duration = Duration::from_secs(8);

struct Workspace {
    fixture: TestRun,
    root: PathBuf,
    a: LocalReconnectSession,
    b: LocalReconnectSession,
    stop: oneshot::Sender<()>,
    server: JoinHandle<()>,
}

impl Workspace {
    async fn start(git_repository: bool) -> Self {
        Self::start_with_panel_owners(git_repository, false).await
    }

    async fn start_with_panel_owners(git_repository: bool, with_workspace_panels: bool) -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        fs::create_dir(&root).unwrap();
        if git_repository {
            git(&root, &["init", "-b", "trunk"]);
            fs::write(root.join("tracked.txt"), b"repository fixture\n").unwrap();
            git(&root, &["add", "--", "tracked.txt"]);
            git(
                &root,
                &[
                    "-c",
                    "user.name=Cate Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--no-gpg-sign",
                    "-m",
                    "Fixture",
                ],
            );
        }
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let runtime = if with_workspace_panels {
            config.start_local_terminals().await
        } else {
            config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
        }
        .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let (stop, stopped) = oneshot::channel();
        let server = tokio::spawn(async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        let a = connect(&config, "workspace-a", 81).await;
        let b = connect(&config, "workspace-b", 82).await;
        Self {
            fixture,
            root: config.runtime.workspace().to_owned(),
            a,
            b,
            stop,
            server,
        }
    }

    async fn finish(self) -> TestRun {
        drop(self.a);
        drop(self.b);
        self.stop.send(()).unwrap();
        timeout(WAIT, self.server).await.unwrap().unwrap();
        self.fixture
    }
}

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed with {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn connect(config: &EngineConfig, name: &str, key: u8) -> LocalReconnectSession {
    let mut client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new(name).unwrap()),
        config.runtime.socket(),
        ClientDeclaration {
            public_key: vec![key],
            name: name.into(),
            features: vec![],
        },
    );
    client.enable_trust().unwrap();
    await_trust(&mut client, TrustState::Trusted).await;
    client
}

async fn await_trust(client: &mut LocalReconnectSession, expected: TrustState) {
    timeout(WAIT, async {
        while client.session().core().state() != DocumentConnectionState::Live
            || !client.session().workspace_ready()
            || client.session().trust().unwrap().state() != expected
        {
            client.step().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected trust state {expected:?}"));
}

fn path(name: &str) -> FilePath {
    FilePath::Utf8(name.into())
}

fn entry(parent: &str, name: &str) -> CreateEntryRequest {
    CreateEntryRequest {
        parent: path(parent),
        name: path(name),
    }
}

async fn settings_reply(
    client: &mut LocalReconnectSession,
    observation: bool,
) -> Result<WorkspaceSettingsFeed, RpcError> {
    let (result, observed) = timeout(WAIT, async {
        loop {
            if let Some(reply) = client.take_workspace_settings_reply() {
                return reply;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("expected settings reply");
    assert_eq!(observed, observation);
    result
}

async fn setting(
    client: &mut LocalReconnectSession,
    key: &str,
    value: serde_json::Value,
) -> Result<WorkspaceSettingsFeed, RpcError> {
    assert!(client.set_workspace_setting(&WorkspaceSettingChange {
        key: key.into(),
        value
    }));
    settings_reply(client, false).await
}

async fn settings_snapshot(client: &mut LocalReconnectSession) -> WorkspaceSettingsFeed {
    assert!(client.observe_workspace_settings(None));
    settings_reply(client, true).await.unwrap()
}

#[tokio::test]
async fn workspace_setting_patches_flow_both_ways_and_invalid_changes_preserve_the_revision() {
    let mut workspace = Workspace::start(false).await;
    let start = settings_snapshot(&mut workspace.a).await;
    assert!(workspace.a.observe_workspace_settings(Some(start.cursor())));
    let scrollback = setting(&mut workspace.b, "terminalScrollback", json!(4321))
        .await
        .unwrap();
    assert_eq!(scrollback.cursor().revision, start.cursor().revision + 1);
    assert!(
        matches!(&scrollback, WorkspaceSettingsFeed::Change { patch, .. } if patch["terminalScrollback"] == json!(4321))
    );
    assert_eq!(
        settings_reply(&mut workspace.a, true).await.unwrap(),
        scrollback
    );

    assert!(
        workspace
            .b
            .observe_workspace_settings(Some(scrollback.cursor()))
    );
    let search = setting(&mut workspace.a, "browserSearchEngine", json!("duckDuckGo"))
        .await
        .unwrap();
    assert_eq!(search.cursor().revision, scrollback.cursor().revision + 1);
    assert!(
        matches!(&search, WorkspaceSettingsFeed::Change { patch, .. } if patch["browserSearchEngine"] == json!("duckDuckGo"))
    );
    assert_eq!(
        settings_reply(&mut workspace.b, true).await.unwrap(),
        search
    );

    for (key, value) in [
        ("terminalScrollback", json!("lots")),
        ("noSuchSetting", json!(1)),
    ] {
        assert_eq!(
            setting(&mut workspace.b, key, value)
                .await
                .unwrap_err()
                .code,
            RpcErrorCode::InvalidRequest
        );
    }
    let final_a = settings_snapshot(&mut workspace.a).await;
    assert_eq!(final_a, settings_snapshot(&mut workspace.b).await);
    assert_eq!(final_a.cursor(), search.cursor());
    assert!(
        matches!(&final_a, WorkspaceSettingsFeed::Snapshot { values, .. }
        if values["terminalScrollback"] == json!(4321) && values["browserSearchEngine"] == json!("duckDuckGo") && !values.contains_key("noSuchSetting"))
    );
    workspace.finish().await;
}

async fn await_document(client: &mut LocalReconnectSession, sequence: u64) {
    timeout(WAIT, async {
        loop {
            let core = client.session().core();
            assert!(
                core.issue().is_none(),
                "document operation failed with {:?}",
                core.issue()
            );
            if core
                .projection()
                .is_some_and(|projection| projection.confirmed().sequence == sequence)
            {
                break;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .unwrap();
}

async fn seed_creation_canvas(workspace: &mut Workspace) -> CanvasId {
    let canvas = CanvasId::new("creation-canvas").unwrap();
    workspace
        .a
        .submit(Batch {
            operations: vec![Operation::CreatePanel {
                id: PanelId::new("creation-host").unwrap(),
                panel: Panel {
                    kind: PanelKind::Canvas,
                    title: "Canvas".into(),
                    canvas: Some(canvas.clone()),
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("creation-dock").unwrap(),
                },
            }],
            discard: Default::default(),
        })
        .unwrap();
    await_document(&mut workspace.a, 1).await;
    canvas
}

#[tokio::test]
async fn seven_canvas_tabs_keep_each_terminal_placement_in_its_own_canvas() {
    let mut workspace = Workspace::start_with_panel_owners(false, true).await;
    let stack = DockId::new("canvas-tab-stack").unwrap();
    let canvases: Vec<_> = (0..7)
        .map(|index| CanvasId::new(format!("workspace-canvas-{index}")).unwrap())
        .collect();
    let tabs: Vec<_> = (0..7)
        .map(|index| PanelId::new(format!("workspace-canvas-tab-{index}")).unwrap())
        .collect();
    workspace
        .a
        .submit(Batch {
            operations: canvases
                .iter()
                .zip(&tabs)
                .enumerate()
                .map(|(index, (canvas, tab))| Operation::CreatePanel {
                    id: tab.clone(),
                    panel: Panel {
                        kind: PanelKind::Canvas,
                        title: format!("Canvas {index}"),
                        canvas: Some(canvas.clone()),
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: if index == 0 {
                        PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: stack.clone(),
                        }
                    } else {
                        PlacementTarget::Tab {
                            stack: stack.clone(),
                            index,
                        }
                    },
                })
                .collect(),
            discard: Default::default(),
        })
        .unwrap();
    await_document(&mut workspace.a, 1).await;

    let mut placed = Vec::new();
    for (index, canvas) in canvases.iter().enumerate().take(7).skip(4) {
        let id = PanelId::new(format!("workspace-terminal-{index}")).unwrap();
        let node = NodeId::new(format!("workspace-terminal-node-{index}")).unwrap();
        let dock = DockId::new(format!("workspace-terminal-dock-{index}")).unwrap();
        workspace
            .a
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: id.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: format!("Canvas process {index}"),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: node.clone(),
                        stack: dock.clone(),
                        rect: Rect {
                            x: 200.0,
                            y: 200.0,
                            width: 640.0,
                            height: 480.0,
                        },
                    },
                }],
                discard: Default::default(),
            })
            .unwrap();
        placed.push((index, id, node, dock));
        await_document(&mut workspace.a, (index - 2) as u64).await;
    }

    let observed = durable_document(&mut workspace.b, 4).await.document;
    let window = &observed.windows[&WindowId::main()];
    assert_eq!(
        window.dock,
        Some(cate_model::Dock::Stack {
            id: stack,
            panels: tabs
        })
    );
    for canvas in &canvases[..4] {
        assert!(observed.canvases[canvas].nodes.is_empty());
    }
    for (index, id, node, dock) in placed {
        let canvas = &observed.canvases[&canvases[index]];
        assert_eq!(canvas.nodes.len(), 1);
        assert_eq!(
            canvas.nodes[&node].dock,
            cate_model::Dock::Stack {
                id: dock,
                panels: vec![id]
            }
        );
    }
    workspace.finish().await;
}

#[tokio::test]
async fn first_and_warm_editor_creations_capture_their_distinct_input_files() {
    let mut workspace = Workspace::start_with_panel_owners(false, true).await;
    let canvas = seed_creation_canvas(&mut workspace).await;
    for (index, (file, contents, x, maximum)) in [
        ("cold.md", "# Cold editor\n", 40.0, Duration::from_secs(15)),
        ("warm.md", "# Warm editor\n", 760.0, Duration::from_secs(5)),
    ]
    .into_iter()
    .enumerate()
    {
        fs::write(workspace.root.join(file), contents).unwrap();
        let panel_id = PanelId::new(format!("creation-editor-{index}")).unwrap();
        let node = NodeId::new(format!("creation-node-{index}")).unwrap();
        let rect = Rect {
            x,
            y: 40.0,
            width: 600.0,
            height: 500.0,
        };
        let started = tokio::time::Instant::now();
        workspace
            .a
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel_id.clone(),
                    panel: Panel {
                        kind: PanelKind::Editor,
                        title: file.into(),
                        canvas: None,
                        worktree: None,
                        fields: [("filePath".into(), serde_json::to_value(path(file)).unwrap())]
                            .into(),
                    },
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: node.clone(),
                        stack: DockId::new(format!("creation-stack-{index}")).unwrap(),
                        rect,
                    },
                }],
                discard: Default::default(),
            })
            .unwrap();
        await_document(&mut workspace.a, index as u64 + 2).await;
        {
            let committed = &workspace
                .a
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .document;
            assert_eq!(committed.canvases[&canvas].nodes[&node].rect, rect);
            assert_eq!(
                committed.panels[&panel_id].editor_file_path(),
                Some(path(file))
            );
        }
        let head = open_text(&mut workspace.a, file).await;
        let EditorValue::Capture(snapshot) = editor(
            &mut workspace.a,
            EditorCommand::Capture(text::Buffer {
                buffer: head.buffer,
            }),
        )
        .await
        .unwrap() else {
            panic!("new Editor must capture the selected file");
        };
        assert_eq!(snapshot.text, contents);
        let elapsed = started.elapsed();
        assert!(elapsed < maximum, "Editor {file} took {elapsed:?}");
        println!("Editor {file} created and captured its input in {elapsed:?}");
    }
    workspace.finish().await;
}

#[tokio::test]
async fn ten_back_to_back_browser_creations_publish_each_initial_tab_to_a_peer() {
    let mut workspace = Workspace::start_with_panel_owners(false, true).await;
    let canvas = seed_creation_canvas(&mut workspace).await;

    let panels: Vec<_> = (0..10)
        .map(|index| PanelId::new(format!("creation-browser-{index}")).unwrap())
        .collect();
    let started = tokio::time::Instant::now();
    for (index, id) in panels.iter().enumerate() {
        workspace
            .a
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: id.clone(),
                    panel: Panel {
                        kind: PanelKind::Browser,
                        title: "Browser".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: NodeId::new(format!("creation-node-{index}")).unwrap(),
                        stack: DockId::new(format!("creation-stack-{index}")).unwrap(),
                        rect: Rect {
                            x: 20.0 + (index % 5) as f64 * 60.0,
                            y: 20.0 + (index / 5) as f64 * 50.0,
                            width: 640.0,
                            height: 480.0,
                        },
                    },
                }],
                discard: Default::default(),
            })
            .unwrap();
    }

    let ((), ()) = tokio::join!(
        await_document(&mut workspace.a, 11),
        await_document(&mut workspace.b, 11)
    );
    let peer = &workspace
        .b
        .session()
        .core()
        .projection()
        .unwrap()
        .confirmed()
        .document;
    assert_eq!(peer.canvases[&canvas].nodes.len(), panels.len());
    for id in panels {
        let state = BrowserPanelState::from_panel(&peer.panels[&id]).unwrap();
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.tabs[0].id, state.active_tab);
        assert_eq!(state.tabs[0].navigation, 0);
        assert_eq!(state.tabs[0].url, cate_model::BROWSER_NEW_TAB_URL);
    }
    println!(
        "ten typed Browser panel creations confirmed in {:?}",
        started.elapsed()
    );
    workspace.finish().await;
}

#[tokio::test]
async fn an_emptied_workspace_reopens_without_recreating_implicit_panels() {
    let mut workspace = Workspace::start(false).await;
    let canvas = CanvasId::new("temporary-canvas").unwrap();
    let canvas_panel = PanelId::new("temporary-canvas-panel").unwrap();
    let child = PanelId::new("temporary-surface").unwrap();
    let panel = |kind, canvas| Panel {
        kind,
        title: "Temporary workspace panel".into(),
        canvas,
        worktree: None,
        fields: Default::default(),
    };

    let fresh = durable_document(&mut workspace.a, 0).await;
    assert!(fresh.document.panels.is_empty());
    assert!(fresh.document.canvases.is_empty());
    workspace
        .a
        .submit(Batch {
            operations: vec![
                Operation::CreatePanel {
                    id: canvas_panel.clone(),
                    panel: panel(PanelKind::Canvas, Some(canvas.clone())),
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("temporary-window-dock").unwrap(),
                    },
                },
                Operation::CreatePanel {
                    id: child.clone(),
                    panel: panel(PanelKind::Surface, None),
                    target: PlacementTarget::CanvasNode {
                        canvas,
                        node: NodeId::new("temporary-node").unwrap(),
                        stack: DockId::new("temporary-node-dock").unwrap(),
                        rect: Rect {
                            x: 80.0,
                            y: 80.0,
                            width: 640.0,
                            height: 480.0,
                        },
                    },
                },
            ],
            discard: Default::default(),
        })
        .unwrap();
    let populated = durable_document(&mut workspace.a, 1).await;
    assert_eq!(populated.document.panels.len(), 2);
    assert_eq!(populated.document.canvases.len(), 1);
    workspace
        .a
        .submit(Batch {
            operations: vec![
                Operation::RemovePanel { id: child },
                Operation::RemovePanel { id: canvas_panel },
            ],
            discard: Default::default(),
        })
        .unwrap();
    assert!(
        durable_document(&mut workspace.a, 2)
            .await
            .document
            .panels
            .is_empty()
    );
    let emptied = durable_document(&mut workspace.b, 2).await;
    assert!(emptied.document.panels.is_empty());
    assert!(emptied.document.canvases.is_empty());
    let root = workspace.root.clone();
    let fixture = workspace.finish().await;

    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
    let runtime = config
        .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
        .await
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut reopened = connect(&config, "workspace-reopened", 83).await;
    let persisted = durable_document(&mut reopened, 2).await;
    assert_ne!(persisted.epoch, emptied.epoch);
    assert_eq!(persisted.document, emptied.document);
    drop(reopened);
    stop.send(()).unwrap();
    timeout(WAIT, serving).await.unwrap().unwrap().unwrap();
}

async fn durable_document(
    client: &mut LocalReconnectSession,
    sequence: u64,
) -> cate_protocol::DocumentSnapshot {
    timeout(WAIT, async {
        loop {
            let core = client.session().core();
            assert!(core.issue().is_none(), "{:?}", core.issue());
            if let Some(projection) = core.projection() {
                let snapshot = projection.confirmed();
                if snapshot.durable_through >= sequence {
                    assert_eq!(snapshot.sequence, sequence);
                    return snapshot.clone();
                }
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("workspace document did not acknowledge a durable revision")
}

#[tokio::test]
async fn repository_changes_use_the_canonical_checkout_opened_through_a_workspace_alias() {
    use cate_protocol::repository_rpc::{
        ChangeArea, ChangeKind, Comparison, DiffRequest, DiffSide,
    };

    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let checkout = fixture.root().join("project");
    let alias = fixture.root().join("alias");
    fs::create_dir(&checkout).unwrap();
    std::os::unix::fs::symlink(&checkout, &alias).unwrap();
    git(&checkout, &["init", "-b", "trunk"]);
    fs::write(checkout.join("file.txt"), b"before\n").unwrap();
    git(&checkout, &["add", "--", "file.txt"]);
    git(
        &checkout,
        &[
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--no-gpg-sign",
            "-m",
            "Fixture",
        ],
    );

    let config = EngineConfig::new(&alias, &fixture.root().join("d")).unwrap();
    assert_eq!(config.runtime.workspace(), checkout.canonicalize().unwrap());
    let runtime = config
        .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
        .await
        .unwrap();
    let trust = runtime.trust();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut client = connect(&config, "aliased-repository", 86).await;
    assert!(client.repository_status().await.unwrap().changes.is_empty());
    fs::write(alias.join("file.txt"), b"after\n").unwrap();
    let status = client.repository_status().await.unwrap();
    assert!(status.repository_present);
    let [change] = status.changes.as_slice() else {
        panic!("one changed repository file expected: {:?}", status.changes);
    };
    assert_eq!(change.path, path("file.txt"));
    assert_eq!(change.area, ChangeArea::Working);
    assert_eq!(change.kind, ChangeKind::Modified);
    let diff = client
        .repository_diff(&DiffRequest {
            comparison: Comparison::Working,
            path: change.path.clone(),
            previous_path: None,
        })
        .await
        .unwrap();
    assert_eq!(
        diff.old,
        DiffSide::Text {
            text: "before\n".into()
        }
    );
    assert_eq!(
        diff.new,
        DiffSide::Text {
            text: "after\n".into()
        }
    );
    assert!(
        durable_document(&mut client, 0)
            .await
            .document
            .panels
            .is_empty()
    );
    drop(client);
    stop.send(()).unwrap();
    timeout(WAIT, serving).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn repository_session_loads_and_stages_the_full_thousand_line_diff_without_review() {
    use cate_protocol::repository_rpc::{
        ChangeArea, Comparison, DiffRequest, DiffSide, IndexEdit, IndexEditRequest,
    };

    let mut workspace = Workspace::start(true).await;
    let filename = "large.ts";
    let original = "before\n";
    fs::write(workspace.root.join(filename), original).unwrap();
    git(&workspace.root, &["add", "--", filename]);
    git(
        &workspace.root,
        &[
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--no-gpg-sign",
            "-m",
            "Capture before state",
            "--",
            filename,
        ],
    );
    let replacement = (1..=1000)
        .map(|line| format!("const value{line} = 'after'"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(workspace.root.join(filename), &replacement).unwrap();

    let mut request = DiffRequest {
        comparison: Comparison::Working,
        path: path(filename),
        previous_path: None,
    };
    for (area, edit) in [
        (ChangeArea::Working, Some(IndexEdit::Stage)),
        (ChangeArea::Staged, Some(IndexEdit::Unstage)),
        (ChangeArea::Working, None),
    ] {
        let status = workspace.a.repository_status().await.unwrap();
        let [change] = status.changes.as_slice() else {
            panic!("expected exactly one changed file during {area:?}");
        };
        assert_eq!(change.path, request.path);
        assert_eq!(change.area, area);
        request.comparison = match edit {
            Some(IndexEdit::Unstage) => Comparison::Staged,
            _ => Comparison::Working,
        };

        let diff = workspace.a.repository_diff(&request).await.unwrap();
        assert_eq!(
            diff.old,
            DiffSide::Text {
                text: original.into()
            }
        );
        let DiffSide::Text { text } = &diff.new else {
            panic!("the long diff did not supply text");
        };
        assert_eq!(text, &replacement);
        assert_eq!(text.lines().count(), 1000);
        assert_eq!(text.lines().nth(200), Some("const value201 = 'after'"));
        assert_eq!(text.lines().last(), Some("const value1000 = 'after'"));

        if let Some(edit) = edit {
            let plan = workspace
                .a
                .repository_prepare_index_edit(&IndexEditRequest {
                    checkout: None,
                    path: request.path.clone(),
                    previous_path: None,
                    edit,
                })
                .await
                .unwrap();
            assert_eq!(plan.diff, diff);
            workspace
                .a
                .repository_apply_index_edit(&plan)
                .await
                .unwrap();
        }
    }

    assert_eq!(
        fs::read_to_string(workspace.root.join(filename)).unwrap(),
        replacement
    );
    assert!(
        durable_document(&mut workspace.a, 0)
            .await
            .document
            .panels
            .is_empty()
    );
    workspace.finish().await;
}

fn presence(client: &LocalReconnectSession) -> Option<&PresenceSnapshot> {
    client.session().presence()?.projection().snapshot()
}

#[tokio::test]
async fn two_native_clients_publish_distinct_focused_and_viewed_panels_to_each_other() {
    let mut workspace = Workspace::start(false).await;
    let first = PanelId::new("focused-by-a").unwrap();
    let second = PanelId::new("focused-by-b").unwrap();
    let dock = DockId::new("presence-dock").unwrap();
    let create = |id: PanelId, target| Operation::CreatePanel {
        panel: Panel {
            title: id.as_str().into(),
            kind: PanelKind::Surface,
            canvas: None,
            worktree: None,
            fields: Default::default(),
        },
        id,
        target,
    };
    workspace
        .a
        .submit(Batch {
            operations: vec![
                create(
                    first.clone(),
                    PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: dock.clone(),
                    },
                ),
                create(
                    second.clone(),
                    PlacementTarget::Tab {
                        stack: dock,
                        index: 1,
                    },
                ),
            ],
            discard: Default::default(),
        })
        .unwrap();
    await_document(&mut workspace.a, 1).await;
    await_document(&mut workspace.b, 1).await;
    for (client, id) in [
        (&mut workspace.a, first.clone()),
        (&mut workspace.b, second.clone()),
    ] {
        assert!(client.enable_presence().unwrap());
        client
            .publish_presence(
                PresenceView {
                    viewed: [id.clone()].into(),
                    focused: Some(id),
                    attention: Attention::Active,
                },
                true,
            )
            .unwrap();
    }
    timeout(WAIT, async {
        loop {
            let a = presence(&workspace.a).is_some_and(|seen| seen.entries.len() == 2);
            let b = presence(&workspace.b).is_some_and(|seen| seen.entries.len() == 2);
            if a && b { break; }
            tokio::select! { progress = workspace.a.step() => { progress.unwrap(); }, progress = workspace.b.step() => { progress.unwrap(); } }
        }
    }).await.expect("both clients must observe the published presence");
    for client in [&workspace.a, &workspace.b] {
        let snapshot = presence(client).unwrap();
        let a = snapshot
            .entries
            .iter()
            .find(|entry| entry.name == "workspace-a")
            .unwrap();
        let b = snapshot
            .entries
            .iter()
            .find(|entry| entry.name == "workspace-b")
            .unwrap();
        assert_ne!(a.connection, b.connection);
        assert_ne!(a.device, b.device);
        assert_eq!(a.focused.as_ref(), Some(&first));
        assert_eq!(a.viewed, [first.clone()].into());
        assert_eq!(b.focused.as_ref(), Some(&second));
        assert_eq!(b.viewed, [second.clone()].into());
    }
    workspace.finish().await;
}

async fn read_file(client: &mut LocalReconnectSession, name: &str) -> FileBytes {
    read_file_with_bound(client, name, 4096).await
}

async fn read_file_with_bound(
    client: &mut LocalReconnectSession,
    name: &str,
    max_bytes: u32,
) -> FileBytes {
    let requested = client.read_file(path(name), max_bytes).unwrap();
    timeout(WAIT, async {
        loop {
            if let Some(read) = client.take_file_result() {
                assert_eq!(read.read, requested);
                assert_eq!(read.path, path(name));
                return read.result.unwrap();
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("expected file contents and digest")
}

async fn editor(
    client: &mut LocalReconnectSession,
    command: EditorCommand,
) -> Result<EditorValue, EditorFailure> {
    client
        .submit_editor(cate_desktop::FilesView::new(1), command)
        .unwrap();
    timeout(WAIT, async {
        loop {
            if let Some(result) = client.take_editor_result(cate_desktop::FilesView::new(1)) {
                return result.outcome;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("expected editor operation response")
}

async fn open_text(client: &mut LocalReconnectSession, name: &str) -> text::Head {
    let Some(head) = editor(client, EditorCommand::Open(text::Open { path: path(name) }))
        .await
        .unwrap()
        .into_head()
    else {
        panic!("expected text file head");
    };
    head
}

#[tokio::test]
async fn repeated_native_text_opens_share_one_buffer_and_reading_an_image_adds_no_buffer() {
    let mut workspace = Workspace::start(false).await;
    let original = b"abc";
    let image = include_bytes!(
        "../../../third_party/gpui-sources/gpui-pre-0.3.12/examples/image/app-icon.png"
    );
    fs::write(workspace.root.join("a.txt"), original).unwrap();
    fs::write(workspace.root.join("logo.png"), image).unwrap();

    let first = open_text(&mut workspace.a, "a.txt").await;
    assert_eq!(open_text(&mut workspace.a, "a.txt").await, first);
    assert_eq!(open_text(&mut workspace.b, "a.txt").await, first);
    let preview_bytes = read_file_with_bound(
        &mut workspace.b,
        "logo.png",
        image.len().try_into().unwrap(),
    )
    .await;
    assert_eq!(preview_bytes.bytes, image);

    let epoch = workspace
        .b
        .session()
        .core()
        .projection()
        .unwrap()
        .confirmed()
        .epoch
        .clone();
    let EditorValue::Catalog(catalog) = editor(
        &mut workspace.b,
        EditorCommand::List(text::List { epoch, after: None }),
    )
    .await
    .unwrap() else {
        panic!("the native Editor must return its live buffer catalog");
    };
    let [retained] = catalog.entries.as_slice() else {
        panic!("only the shared text resource should be in the buffer catalog");
    };
    assert_eq!(retained.buffer, first.buffer);
    assert_eq!(retained.path, path("a.txt"));
    let preview = open_text(&mut workspace.b, "logo.png").await;
    assert!(preview.read_only);
    assert_ne!(preview.buffer, first.buffer);
    workspace.finish().await;
}

#[tokio::test]
async fn two_native_editor_views_receive_each_others_exact_buffer_revisions() {
    let mut workspace = Workspace::start(false).await;
    fs::write(workspace.root.join("shared.txt"), "hello world").unwrap();
    let first = open_text(&mut workspace.a, "shared.txt").await;
    let second = open_text(&mut workspace.b, "shared.txt").await;
    assert_eq!(first, second);

    async fn capture(client: &mut LocalReconnectSession, head: &text::Head, expected: &str) {
        let EditorValue::Capture(snapshot) = editor(
            client,
            EditorCommand::Capture(text::Buffer {
                buffer: head.buffer,
            }),
        )
        .await
        .unwrap() else {
            panic!("expected the native text capture");
        };
        assert_eq!(&snapshot.head, head);
        assert_eq!(snapshot.text, expected);
    }

    async fn edit(
        client: &mut LocalReconnectSession,
        head: text::Head,
        start: u32,
        delete_bytes: u32,
        insert: &str,
    ) -> text::Head {
        let Some(next) = editor(
            client,
            EditorCommand::Edit(text::Edit {
                buffer: head.buffer,
                edit: TextEdit {
                    expected: head.version.clone(),
                    start,
                    delete_bytes,
                    insert: insert.into(),
                },
            }),
        )
        .await
        .unwrap()
        .into_head() else {
            panic!("expected the edit to return a new text head");
        };
        assert_eq!(next.buffer, head.buffer);
        assert_ne!(next.version, head.version);
        next
    }

    async fn observe(client: &mut LocalReconnectSession, expected: &text::Head) {
        timeout(WAIT, async {
            loop {
                match client.take_editor_update(cate_desktop::FilesView::new(1)) {
                    Some(EditorWatchUpdate::Head(head)) if head.version == expected.version => {
                        assert_eq!(&*head, expected);
                        return;
                    }
                    Some(EditorWatchUpdate::Head(head)) => {
                        assert_eq!(head.buffer, expected.buffer);
                    }
                    Some(EditorWatchUpdate::Ended { buffer, reason }) => {
                        panic!("the shared text watch for {buffer:?} ended: {reason:?}");
                    }
                    None => {
                        client.step().await.unwrap();
                    }
                }
            }
        })
        .await
        .expect("the peer should see the exact edited head");
    }

    capture(&mut workspace.a, &first, "hello world").await;
    capture(&mut workspace.b, &second, "hello world").await;
    workspace
        .a
        .watch_editor(
            cate_desktop::FilesView::new(1),
            first.buffer,
            Some(first.clone()),
        )
        .unwrap();
    workspace
        .b
        .watch_editor(cate_desktop::FilesView::new(1), second.buffer, Some(second))
        .unwrap();

    let local = edit(&mut workspace.a, first, 5, 6, ", you").await;
    observe(&mut workspace.b, &local).await;
    capture(&mut workspace.b, &local, "hello, you").await;

    let prefixed = edit(&mut workspace.b, local, 0, 0, "> ").await;
    observe(&mut workspace.a, &prefixed).await;
    capture(&mut workspace.a, &prefixed, "> hello, you").await;

    let deleted = edit(&mut workspace.b, prefixed, 2, 5, "").await;
    observe(&mut workspace.a, &deleted).await;
    let final_head = edit(&mut workspace.a, deleted, 7, 0, "!").await;
    observe(&mut workspace.b, &final_head).await;
    for client in [&mut workspace.a, &mut workspace.b] {
        capture(client, &final_head, "> , you!").await;
    }
    assert_eq!(
        fs::read_to_string(workspace.root.join("shared.txt")).unwrap(),
        "hello world"
    );
    workspace.finish().await;
}

#[tokio::test]
async fn the_legacy_paced_typing_workload_advances_one_live_editor_revision_per_key() {
    use std::time::Instant;

    let mut workspace = Workspace::start(false).await;
    let path = workspace.root.join("paced-editor.txt");
    fs::write(&path, "").unwrap();
    let mut head = open_text(&mut workspace.a, "paced-editor.txt").await;
    assert_eq!(open_text(&mut workspace.b, "paced-editor.txt").await, head);
    let input = "The quick brown fox jumps over the lazy dog. ".repeat(6);
    let mut longest = Duration::ZERO;
    let mut busy_retries = 0;

    for (offset, key) in input.char_indices() {
        let start = Instant::now();
        let mut retries = 0;
        let reply = loop {
            let outcome = editor(
                &mut workspace.a,
                EditorCommand::Edit(text::Edit {
                    buffer: head.buffer,
                    edit: TextEdit {
                        expected: head.version.clone(),
                        start: offset.try_into().unwrap(),
                        delete_bytes: 0,
                        insert: key.into(),
                    },
                }),
            )
            .await;
            match outcome {
                Err(EditorFailure::Remote(error))
                    if error.code == RpcErrorCode::Conflict
                        && error.message == "text owner busy"
                        && retries < 4 =>
                {
                    retries += 1;
                    busy_retries += 1;
                    tokio::time::sleep(Duration::from_millis(30 * retries)).await;
                }
                response => break response.unwrap(),
            }
        };
        let Some(next) = reply.into_head() else {
            panic!("native edit did not return an updated head at byte {offset}");
        };
        assert_eq!(next.buffer, head.buffer);
        assert_ne!(next.version, head.version);
        assert_eq!(next.bytes as usize, offset + key.len_utf8());
        head = next;
        longest = longest.max(start.elapsed());
        tokio::time::sleep(Duration::from_millis(8)).await;
    }

    let EditorValue::Capture(snapshot) = editor(
        &mut workspace.b,
        EditorCommand::Capture(text::Buffer {
            buffer: head.buffer,
        }),
    )
    .await
    .unwrap() else {
        panic!("the second native client could not capture the completed draft");
    };
    assert_eq!(snapshot.head, head);
    assert_eq!(snapshot.text, input);
    assert_eq!(fs::read(path).unwrap(), b"");
    workspace.finish().await;
    println!(
        "{} live native editor revisions, {busy_retries} busy retries, slowest reply {longest:?}",
        input.len()
    );
    assert!(
        longest < Duration::from_millis(500),
        "a native edit exceeded the legacy 500 ms input budget: {longest:?}"
    );
}

#[tokio::test]
#[ignore = "gap: editor-wire-rejects-legacy-mobile-edit-past-eof"]
async fn the_native_editor_appends_a_legacy_mobile_edit_past_eof() {
    let mut workspace = Workspace::start(false).await;
    let path = workspace.root.join("boundary.txt");
    fs::write(&path, "abc").unwrap();
    let head = open_text(&mut workspace.a, "boundary.txt").await;
    assert_eq!(open_text(&mut workspace.b, "boundary.txt").await, head);
    let insert = |start, delete_bytes| {
        EditorCommand::Edit(text::Edit {
            buffer: head.buffer,
            edit: TextEdit {
                expected: head.version.clone(),
                start,
                delete_bytes,
                insert: "d".into(),
            },
        })
    };
    let attempted = editor(&mut workspace.a, insert(10, 5)).await;
    if attempted.is_err() {
        let EditorValue::Capture(snapshot) = editor(
            &mut workspace.b,
            EditorCommand::Capture(text::Buffer {
                buffer: head.buffer,
            }),
        )
        .await
        .unwrap() else {
            panic!("expected peer capture after refusing a range");
        };
        assert_eq!(snapshot.head, head);
        assert_eq!(snapshot.text, "abc");
        assert!(
            matches!(
                editor(&mut workspace.a, insert(3, 0)).await.unwrap(),
                EditorValue::Head(next) if next.version != head.version
            ),
            "explicit bounded append must advance the revision"
        );
    }
    let EditorValue::Capture(snapshot) = editor(
        &mut workspace.b,
        EditorCommand::Capture(text::Buffer {
            buffer: head.buffer,
        }),
    )
    .await
    .unwrap() else {
        panic!("expected peer capture of the appended text");
    };
    assert_eq!(snapshot.text, "abcd");
    assert_ne!(snapshot.head.version, head.version);
    assert_eq!(fs::read(path).unwrap(), b"abc");
    workspace.finish().await;
    assert!(
        attempted.is_ok(),
        "the mobile edit must clamp its range before reaching the strict native editor: {:?}",
        attempted.err()
    );
}

fn prepare_save(head: &text::Head, baseline: text::DiskVersion) -> text::PrepareSave {
    text::PrepareSave {
        recreate: false,
        create_parents: false,
        destination: None,
        overwrite: None,
        buffer: head.buffer,
        operation: head.save_counter + 1,
        expected: head.version.clone(),
        baseline,
    }
}

async fn list_directory(client: &mut LocalReconnectSession, name: &str) -> Vec<String> {
    let opened = client
        .open_directory(cate_desktop::FilesView::new(1), path(name))
        .unwrap();
    let result = timeout(WAIT, async {
        loop {
            if let Some(page) = client.take_directory_page(cate_desktop::FilesView::new(1)) {
                assert_eq!(page.listing, opened);
                assert!(page.page.complete);
                return page.page.entries;
            }
            assert!(
                client
                    .take_directory_failure(cate_desktop::FilesView::new(1))
                    .is_none()
            );
            client.step().await.unwrap();
        }
    })
    .await
    .expect("expected one complete directory listing");
    client.close_directory(cate_desktop::FilesView::new(1));
    result
        .into_iter()
        .map(|entry| match entry.name {
            FilePath::Utf8(name) => name,
            FilePath::UnixBytes(bytes) => String::from_utf8(bytes).unwrap(),
            FilePath::WindowsUtf16(_) => {
                panic!("a Unix runtime returned a Windows directory entry")
            }
        })
        .collect()
}

#[tokio::test]
async fn two_clients_share_file_bytes_and_hashes_refuse_a_stale_baseline_and_observe_move_and_remove()
 {
    let mut workspace = Workspace::start(false).await;
    let created = workspace
        .a
        .import_workspace_file(entry(".", "shared.txt"), b"v1".to_vec(), None)
        .await
        .unwrap();
    assert_eq!(created, path("shared.txt"));
    let before = open_text(&mut workspace.a, "shared.txt").await;
    let read = read_file(&mut workspace.b, "shared.txt").await;
    assert_eq!(read.bytes, b"v1");
    assert_eq!(read.sha256, before.baseline.sha256);
    assert_eq!(read.sha256, <[u8; 32]>::from(Sha256::digest(b"v1")));
    let peer = open_text(&mut workspace.b, "shared.txt").await;
    assert_eq!(peer, before);
    let Some(edited) = editor(
        &mut workspace.b,
        EditorCommand::Edit(text::Edit {
            buffer: peer.buffer,
            edit: TextEdit {
                expected: peer.version,
                start: 0,
                delete_bytes: 2,
                insert: "v2 from B".into(),
            },
        }),
    )
    .await
    .unwrap()
    .into_head() else {
        panic!("expected peer's edited file head");
    };
    let EditorValue::Prepared(prepared) = editor(
        &mut workspace.b,
        EditorCommand::PrepareSave(prepare_save(&edited, edited.baseline)),
    )
    .await
    .unwrap() else {
        panic!("expected valid peer save plan");
    };
    let EditorValue::Saved(saved) = editor(
        &mut workspace.b,
        EditorCommand::Save(text::Save {
            buffer: edited.buffer,
            operation: prepared.operation,
        }),
    )
    .await
    .unwrap() else {
        panic!("expected successful peer save");
    };
    assert_eq!(saved.info.status, text::SaveStatus::Saved);
    assert_eq!(
        fs::read(workspace.root.join("shared.txt")).unwrap(),
        b"v2 from B"
    );
    let current = open_text(&mut workspace.a, "shared.txt").await;
    assert_eq!(current.baseline, saved.head.baseline);
    assert_ne!(current.baseline.sha256, before.baseline.sha256);
    let stale = editor(
        &mut workspace.a,
        EditorCommand::PrepareSave(prepare_save(&current, before.baseline)),
    )
    .await;
    assert!(
        matches!(stale, Err(EditorFailure::Remote(error)) if error.code == RpcErrorCode::Conflict)
    );
    assert_eq!(
        fs::read(workspace.root.join("shared.txt")).unwrap(),
        b"v2 from B"
    );
    assert_eq!(
        read_file(&mut workspace.a, "shared.txt").await.sha256,
        current.baseline.sha256
    );

    workspace
        .a
        .create_workspace_directory(&entry(".", "dir"))
        .await
        .unwrap();
    assert_eq!(
        workspace
            .b
            .move_workspace_entry(&MoveEntryRequest {
                source: entry(".", "shared.txt"),
                destination: entry("dir", "moved.txt"),
                observed: None
            })
            .await
            .unwrap(),
        path("dir/moved.txt")
    );
    assert_eq!(list_directory(&mut workspace.a, "dir").await, ["moved.txt"]);
    workspace
        .a
        .remove_workspace_entry(&RemoveEntryRequest {
            entry: entry("dir", "moved.txt"),
            observed: None,
        })
        .await
        .unwrap();
    assert!(list_directory(&mut workspace.b, "dir").await.is_empty());
    workspace.finish().await;
}

async fn run_search(client: &mut LocalReconnectSession, query: Search) -> Vec<SearchMatch> {
    let id = client
        .start_workspace_search(cate_desktop::FilesView::new(1), query)
        .unwrap();
    timeout(WAIT, async {
        let mut rows = Vec::new();
        loop {
            if let Some(update) =
                client.take_workspace_search_update(cate_desktop::FilesView::new(1))
            {
                assert_eq!(update.search, id);
                let batch = update.result.unwrap();
                rows.extend(batch.matches);
                if batch.done {
                    return rows;
                }
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("expected complete workspace search")
}

#[tokio::test]
async fn both_native_clients_search_the_same_live_runtime_filesystem() {
    let mut workspace = Workspace::start(false).await;
    fs::write(
        workspace.root.join("needle-haystack.ts"),
        b"export const needle = 1\n",
    )
    .unwrap();
    let query = Search {
        query: "needle".into(),
        mode: SearchMode::Path,
        case_sensitive: true,
        max_matches: 10,
        scope: None,
        excludes: vec![],
        respect_ignore: true,
        is_regex: false,
        whole_word: false,
        includes: Vec::new(),
    };
    let from_a = run_search(&mut workspace.a, query.clone()).await;
    let from_b = run_search(&mut workspace.b, query).await;
    assert_eq!(from_a, from_b);
    assert_eq!(
        from_a,
        [SearchMatch {
            path: FilePath::UnixBytes(b"needle-haystack.ts".to_vec()),
            kind: FileEntryKind::File,
            content: None
        }]
    );
    workspace.finish().await;
}

#[tokio::test]
async fn native_content_requeries_apply_case_exclusions_and_gitignore_to_exact_results() {
    use std::collections::BTreeSet;

    let mut workspace = Workspace::start(true).await;
    fs::create_dir(workspace.root.join("ignored")).unwrap();
    fs::write(workspace.root.join(".gitignore"), b"ignored/\n").unwrap();
    for (file, contents) in [
        ("state.ts", "const useState = 1;\n"),
        ("widget.tsx", "\n  useState(2);\n"),
        ("ignored/agent.ts", "useState(3);\n"),
    ] {
        fs::write(workspace.root.join(file), contents).unwrap();
    }

    let query = Search {
        query: "usestate".into(),
        mode: SearchMode::Content,
        case_sensitive: false,
        max_matches: 10,
        scope: None,
        excludes: Vec::new(),
        respect_ignore: true,
        is_regex: false,
        whole_word: false,
        includes: Vec::new(),
    };
    let found = |rows: Vec<SearchMatch>| {
        rows.into_iter()
            .map(|row| row.path)
            .collect::<BTreeSet<_>>()
    };
    let unix_path = |value: &str| FilePath::UnixBytes(value.as_bytes().to_vec());
    let baseline = run_search(&mut workspace.a, query.clone()).await;
    let widget = baseline
        .iter()
        .find(|row| row.path == unix_path("widget.tsx"))
        .unwrap();
    let content = widget.content.as_ref().unwrap();
    assert_eq!(content.line, 2);
    assert_eq!(
        &content.snippet[usize::from(content.match_start)..usize::from(content.match_end)],
        "useState"
    );
    assert_eq!(
        found(baseline),
        [unix_path("state.ts"), unix_path("widget.tsx")].into()
    );

    for empty in [
        Search {
            query: "not_found_in_workspace".into(),
            ..query.clone()
        },
        Search {
            query: "useState|useEffect".into(),
            ..query.clone()
        },
        Search {
            case_sensitive: true,
            ..query.clone()
        },
    ] {
        assert!(run_search(&mut workspace.a, empty).await.is_empty());
    }
    let excluded = Search {
        excludes: vec!["*.tsx".into()],
        ..query.clone()
    };
    assert_eq!(
        found(run_search(&mut workspace.a, excluded).await),
        [unix_path("state.ts")].into()
    );
    let no_ignore = Search {
        respect_ignore: false,
        ..query
    };
    assert_eq!(
        found(run_search(&mut workspace.a, no_ignore).await),
        [
            unix_path("state.ts"),
            unix_path("widget.tsx"),
            unix_path("ignored/agent.ts")
        ]
        .into()
    );
    workspace.finish().await;
}

#[tokio::test]
async fn both_native_clients_read_the_runtime_git_root_and_trunk_branch() {
    let mut workspace = Workspace::start(true).await;
    let status_a = workspace.a.repository_status().await.unwrap();
    let status_b = workspace.b.repository_status().await.unwrap();
    assert!(status_a.repository_present && status_a.head.is_some());
    assert_eq!(status_a, status_b);
    let branches_a = workspace.a.repository_branches().await.unwrap();
    let branches_b = workspace.b.repository_branches().await.unwrap();
    assert_eq!(branches_a, branches_b);
    assert_eq!(branches_a.head, status_a.head);
    assert_eq!(branches_a.current, Some(path("refs/heads/trunk")));
    let tracked = read_file(&mut workspace.b, "tracked.txt").await;
    assert_eq!(
        tracked.bytes,
        fs::read(workspace.root.join("tracked.txt")).unwrap()
    );
    workspace.finish().await;
}

#[tokio::test]
async fn workspace_trust_revocation_and_grant_propagate_between_clients_and_gate_git_status() {
    let mut workspace = Workspace::start(true).await;
    workspace.b.decide_trust(false).unwrap();
    await_trust(&mut workspace.b, TrustState::Untrusted).await;
    await_trust(&mut workspace.a, TrustState::Untrusted).await;
    let refused = workspace.a.repository_status().await.unwrap_err();
    assert!(
        matches!(refused, DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error)) if error.code == RpcErrorCode::Unauthorized)
    );

    workspace.a.decide_trust(true).unwrap();
    await_trust(&mut workspace.a, TrustState::Trusted).await;
    await_trust(&mut workspace.b, TrustState::Trusted).await;
    assert!(
        workspace
            .b
            .repository_status()
            .await
            .unwrap()
            .repository_present
    );
    workspace.finish().await;
}

#[tokio::test]
async fn native_relation_mutations_preserve_editable_text_and_read_only_image_ownership() {
    use cate_model::{Relation, RelationId};

    let mut workspace = Workspace::start_with_panel_owners(false, true).await;
    fs::write(workspace.root.join("related.txt"), "editable text").unwrap();
    fs::write(
        workspace.root.join("related.png"),
        include_bytes!(
            "../../../third_party/gpui-sources/gpui-pre-0.3.12/examples/image/app-icon.png"
        ),
    )
    .unwrap();

    let terminal = PanelId::new("agent").unwrap();
    let text_editor = PanelId::new("text-editor").unwrap();
    let image_editor = PanelId::new("image-editor").unwrap();
    let links = [
        RelationId::new("agent-uses-text").unwrap(),
        RelationId::new("agent-uses-image").unwrap(),
    ];
    let stack = DockId::new("main").unwrap();
    let mut operations = vec![Operation::CreatePanel {
        id: terminal.clone(),
        panel: Panel {
            kind: PanelKind::Terminal,
            title: "Agent Terminal".into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        },
        target: PlacementTarget::Window {
            window: WindowId::main(),
            stack: stack.clone(),
        },
    }];
    for (index, (editor, file)) in [(text_editor, "related.txt"), (image_editor, "related.png")]
        .into_iter()
        .enumerate()
    {
        operations.extend([
            Operation::CreatePanel {
                id: editor.clone(),
                panel: Panel {
                    kind: PanelKind::Editor,
                    title: file.into(),
                    canvas: None,
                    worktree: None,
                    fields: [("filePath".into(), serde_json::to_value(path(file)).unwrap())].into(),
                },
                target: PlacementTarget::Tab {
                    stack: stack.clone(),
                    index: 1,
                },
            },
            Operation::AddRelation {
                id: links[index].clone(),
                relation: Relation {
                    from: terminal.clone(),
                    to: editor,
                    from_side: None,
                    to_side: None,
                    waypoint: None,
                },
            },
        ]);
    }
    workspace
        .a
        .submit(Batch {
            operations,
            discard: Default::default(),
        })
        .unwrap();
    await_document(&mut workspace.a, 1).await;

    let image_head = open_text(&mut workspace.b, "related.png").await;
    assert!(image_head.read_only);
    assert!(!image_head.dirty);
    let text_head = open_text(&mut workspace.b, "related.txt").await;
    assert!(!text_head.read_only);
    let observed = durable_document(&mut workspace.b, 1).await.document;
    let text_link = observed.relations[&links[0]].clone();
    assert_eq!(observed.relations[&links[1]].from, terminal);

    for (sequence, mutation) in [
        (
            2,
            Operation::RemoveRelation {
                id: links[0].clone(),
            },
        ),
        (
            3,
            Operation::AddRelation {
                id: links[0].clone(),
                relation: text_link,
            },
        ),
    ] {
        workspace
            .a
            .submit(Batch {
                operations: vec![mutation],
                discard: Default::default(),
            })
            .unwrap();
        await_document(&mut workspace.a, sequence).await;
        let observed = durable_document(&mut workspace.b, sequence).await.document;
        assert_eq!(observed.relations.contains_key(&links[0]), sequence == 3);
        assert!(observed.relations.contains_key(&links[1]));
        assert_eq!(open_text(&mut workspace.b, "related.png").await, image_head);
    }

    assert!(matches!(
        setting(&mut workspace.b, "panelRelationsEnabled", json!(false)).await.unwrap(),
        WorkspaceSettingsFeed::Change { patch, .. } if patch["panelRelationsEnabled"] == json!(false)
    ));
    assert_eq!(open_text(&mut workspace.b, "related.txt").await, text_head);
    workspace.finish().await;
}
