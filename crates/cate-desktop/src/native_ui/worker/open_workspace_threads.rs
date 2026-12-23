//! Agent threads across two open workspaces, each with its own runtime and a
//! fixture Codex: one reports its turns, the other waits for the person to
//! approve Cate's hooks.

use super::{phase2_desktop_app_opening::open_after_trust, *};
use crate::native_ui::agent_threads::{
    OpenThreads, SwitchProgress, ThreadAction, ThreadSwitch, ThreadWatches, unreported,
};
use cate_model::{AgentProvider, AgentStatus, DockId, Panel, PanelKind, PlacementTarget, WindowId};
use cate_test_support::FixtureProcess;
use serde_json::{Value, json};
use std::{os::unix::fs::PermissionsExt, time::Instant};

/// A workspace served by a runtime whose Codex is the fixture CLI.
struct Codex {
    workspace: DesktopWorkspace,
    root: PathBuf,
    state: PathBuf,
    panel: PanelId,
    _runtime: FixtureProcess,
}

impl Codex {
    /// `reports`: its hooks run from the start of its first turn. Else Codex
    /// still holds them back for approval.
    async fn serve(fixture: &Path, data: &DataPaths, name: &str, reports: bool) -> Self {
        let root = fixture.join(name);
        let state = fixture.join(format!("{name}-codex"));
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(state.join("sessions")).unwrap();
        let bridge = std::env::var_os("CATE_TEST_CLI").expect("inject the fixture CLI");
        let header = json!({
            "type": "session_meta",
            "payload": { "id": "fixture-session", "cwd": root }
        });
        fs::write(state.join("header"), format!("{header}\n")).unwrap();
        let codex = Self {
            workspace: DesktopWorkspace::Local(root.clone()),
            panel: PanelId::new(format!("{name}-agent")).unwrap(),
            _runtime: {
                let executable = state.join("codex");
                fs::write(
                    &executable,
                    include_str!("../../../../../fixtures/agents/codex-resume-fixture.sh"),
                )
                .unwrap();
                fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
                let profiles = json!({ "codex": {
                    "executable": executable,
                    "environment": {
                        "CATE_PROVIDER_FIXTURE": state,
                        "CATE_PROVIDER_BRIDGE": bridge.to_str().unwrap(),
                        "CATE_PROVIDER_TRANSCRIPT": transcript(&state),
                        "CODEX_HOME": state,
                        "HOME": state,
                    },
                    "hook_bridge": bridge.to_str().unwrap(),
                }});
                let catalog = fixture.join(format!("{name}-profiles.json"));
                fs::write(&catalog, profiles.to_string()).unwrap();
                let paths = WorkspacePaths::new(&root, data).unwrap();
                let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject the engine");
                let mut runtime = FixtureProcess::spawn(
                    Command::new(engine)
                        .env_clear()
                        .arg("serve")
                        .arg(paths.workspace())
                        .arg("--data-root")
                        .arg(paths.data_root())
                        .args(["--shell", "/bin/sh", "--shell-home"])
                        .arg(&state)
                        .arg("--agent-profiles")
                        .arg(catalog)
                        .current_dir(fixture),
                )
                .unwrap();
                let ready = runtime.read_json("").await.unwrap();
                assert_eq!(ready["runtime_id"], paths.runtime_id());
                runtime
            },
            root,
            state,
        };
        if reports {
            let prompt = codex.hook("UserPromptSubmit").to_string();
            fs::write(codex.state.join("payload"), prompt).unwrap();
        } else {
            fs::write(codex.state.join("unverified"), []).unwrap();
        }
        codex
    }

    fn hook(&self, event: &str) -> Value {
        json!({
            "hook_event_name": event,
            "session_id": "fixture-session",
            "turn_id": "fixture-turn",
            "cwd": self.root,
            "transcript_path": transcript(&self.state),
            "prompt": "fixture prompt",
        })
    }

    /// Codex reports `event` through Cate's hook.
    fn report(&self, event: &str) {
        let draft = self.state.join("hook.draft");
        fs::write(&draft, self.hook(event).to_string()).unwrap();
        fs::rename(draft, self.state.join("hook.json")).unwrap();
    }

    /// Starts Codex in a new panel of the shown workspace.
    async fn start(&self, window: &mut Window) {
        let shown = window
            .until("document that offers Codex", |window| {
                matches!(&window.snapshot.screen,
                    Screen::Workspace { folder, document: Some(document), .. }
                        if *folder == self.workspace && document.layout.is_some())
                    && window
                        .snapshot
                        .agents
                        .agents
                        .as_ref()
                        .is_some_and(|agents| agents.contains(&AgentProvider::Codex))
            })
            .await;
        let Screen::Workspace {
            document: Some(document),
            ..
        } = &shown.screen
        else {
            unreachable!()
        };
        let epoch = document.layout.as_ref().unwrap().epoch.clone();
        // The canvas shows the new terminal.
        window.canvas.send_replace(CanvasDemand {
            folder: Some(self.workspace.clone()),
            terminals: vec![self.panel.clone()],
            ..Default::default()
        });
        window
            .request(Request::SpawnAgent {
                folder: self.workspace.clone(),
                epoch,
                provider: AgentProvider::Codex,
                setup: None,
                operation: Box::new(cate_model::Operation::CreatePanel {
                    id: self.panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "Terminal".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("threads-main").unwrap(),
                    },
                }),
            })
            .await;
    }

    /// What Codex reports where `workspace` is open, shown or not.
    fn status(&self, snapshot: &Snapshot) -> Option<AgentStatus> {
        let activity = match &snapshot.screen {
            Screen::Workspace { folder, .. } if *folder == self.workspace => {
                snapshot.agent_activity.as_deref()
            }
            _ => snapshot
                .kept
                .values()
                .find(|kept| kept.workspace == self.workspace)?
                .activity
                .as_deref(),
        }?;
        activity
            .activity
            .entries
            .iter()
            .find(|entry| entry.session.panel == self.panel)
            .map(|entry| entry.status)
    }
}

fn transcript(state: &Path) -> PathBuf {
    state.join("sessions/rollout-fixture-fixture-session.jsonl")
}

/// The window's side: it reads the threads of every snapshot, as the sidebar
/// does.
struct Window {
    requests: mpsc::Sender<Request>,
    canvas: watch::Sender<CanvasDemand>,
    snapshots: watch::Receiver<Snapshot>,
    snapshot: Snapshot,
    threads: ThreadWatches,
    clock: Instant,
    drafts: watch::Sender<EditorDrafts>,
}

impl Window {
    async fn request(&self, request: Request) {
        self.requests.send(request).await.unwrap();
    }

    /// Reads until `reached`, also as time passes.
    async fn until(&mut self, stage: &str, reached: impl Fn(&Self) -> bool) -> Snapshot {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.snapshot = self.snapshots.borrow_and_update().clone();
            self.threads
                .read_snapshot(&self.snapshot, self.clock.elapsed());
            if reached(self) {
                return self.snapshot.clone();
            }
            assert!(
                Instant::now() < deadline,
                "no {stage}: listed {:?}, warned {:?}, notice {:?}",
                self.listed(),
                self.warning(),
                self.snapshot.notice
            );
            let _ = tokio::time::timeout(Duration::from_millis(20), self.snapshots.changed()).await;
        }
    }

    /// The panels listed as threads, with their workspaces.
    fn listed(&self) -> Vec<(DesktopWorkspace, PanelId)> {
        self.threads
            .in_order(&self.snapshot.history.listed)
            .flat_map(|(workspace, read)| {
                let threads = read.threads.iter();
                threads.map(|thread| (workspace.clone(), thread.panel.clone()))
            })
            .collect()
    }

    /// The warning's count and the workspace it opens.
    fn warning(&self) -> Option<(usize, DesktopWorkspace)> {
        let open: Vec<_> = self
            .threads
            .in_order(&self.snapshot.history.listed)
            .map(|(workspace, read)| OpenThreads {
                workspace,
                name: "workspace".into(),
                read,
                focused: None,
                renaming: None,
            })
            .collect();
        unreported(&open).map(|(count, workspace)| (count, workspace.clone()))
    }

    /// Opens what a click on a thread or the warning asks for.
    async fn act(&mut self, action: ThreadAction) {
        let mut switch = ThreadSwitch::needed(&action, &self.snapshot.screen, None).unwrap();
        let (shown, delivered) = tokio::sync::oneshot::channel();
        self.request(Request::ShowKeptWorkspace {
            workspace: switch.workspace().clone(),
            shown,
        })
        .await;
        assert!(delivered.await.unwrap(), "the kept workspace was refused");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.until("snapshot", |_| true).await;
            match switch.progress(&self.snapshot.screen) {
                SwitchProgress::Shown => return,
                SwitchProgress::Waiting => {}
                SwitchProgress::Elsewhere => panic!("the thread's workspace did not open"),
            }
            assert!(Instant::now() < deadline, "the switch did not finish");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn request_peek(
        &self,
        workspace: &DesktopWorkspace,
    ) -> tokio::sync::oneshot::Receiver<bool> {
        let (shown, delivered) = tokio::sync::oneshot::channel();
        self.request(Request::ShowKeptWorkspace {
            workspace: workspace.clone(),
            shown,
        })
        .await;
        delivered
    }

    async fn edit_at_hover_origin(
        &mut self,
        workspace: &DesktopWorkspace,
    ) -> (PanelId, u64, crate::native_ui::editor::DraftBasis) {
        let shown = self
            .until("admitted files at the hover origin", |window| {
                matches!(&window.snapshot.screen, Screen::Workspace { folder, document: Some(document), .. }
                    if folder == workspace && document.layout.is_some() && document.file_attachment.is_some())
            })
            .await;
        let Screen::Workspace {
            document: Some(document),
            ..
        } = &shown.screen
        else {
            panic!("the hover origin has no document");
        };
        let epoch = document.layout.as_ref().unwrap().epoch.clone();
        let panel = PanelId::new("thread-peek-editor").unwrap();
        self.request(Request::CreateCanvasEditor {
            folder: workspace.clone(),
            epoch,
            operation: Box::new(cate_model::Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Editor,
                    title: "note.md".into(),
                    canvas: None,
                    worktree: None,
                    fields: [("filePath".into(), json!(FilePath::Utf8("note.md".into())))].into(),
                },
                target: PlacementTarget::Tab {
                    stack: DockId::new("threads-main").unwrap(),
                    index: 1,
                },
            }),
        })
        .await;
        let shown = self
            .until("the origin's Editor buffer", |window| {
                matches!(super::files_panel_test::panel_files(&window.snapshot.screen, &panel),
                Some(FilesScreen::Editor(_, editor)) if editor.draft_basis.is_some()
                    && editor.text.as_deref() == Some("on disk"))
            })
            .await;
        let Some(FilesScreen::Editor(id, editor)) =
            super::files_panel_test::panel_files(&shown.screen, &panel)
        else {
            unreachable!();
        };
        (panel, *id, editor.draft_basis.clone().unwrap())
    }
}

#[tokio::test]
async fn threads_cover_a_shown_and_a_kept_workspace_with_real_agents() {
    tokio::time::timeout(
        Duration::from_secs(60),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().canonicalize().unwrap();
            let data_root = root.join("d");
            let data = DataPaths::new(&data_root).unwrap();
            let mut device = fixture_device(&root, data_root).await;
            let silent = Codex::serve(&root, &data, "p", false).await;
            let reporting = Codex::serve(&root, &data, "q", true).await;
            let (requests, incoming) = mpsc::channel(8);
            let (canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
            let (_presence, presence_input) = watch::channel(None);
            let (draft_input, drafts) = watch::channel(EditorDrafts::new());
            let (updates, snapshots) = watch::channel(Snapshot::starting());
            let (shutdown, closing) = watch::channel(false);
            let mut owner = Owner {
                incoming,
                demanded_canvas,
                presence_input,
                drafts,
                editor_generation: 0,
                ssh_launcher: PathBuf::from("/usr/bin/ssh"),
                ssh_helper: std::env::current_exe().unwrap(),
                ssh_prompt_root: root.clone(),
                ssh_scope: None,
                ssh_releases: None,
                exports: None,
                updates,
                closing,
                quit_blockers: Default::default(),
            };
            let actions = tokio::spawn(async move {
                let mut window = Window {
                    requests,
                    canvas,
                    snapshot: Snapshot::starting(),
                    snapshots,
                    threads: ThreadWatches::default(),
                    clock: Instant::now(),
                    drafts: draft_input,
                };
                let first = open_after_trust(
                    &window.requests,
                    &mut window.snapshots,
                    silent.root.clone(),
                    None,
                    true,
                )
                .await;
                silent.start(&mut window).await;
                window
                    .until("silent Codex", |window| {
                        silent.status(&window.snapshot) == Some(AgentStatus::Unknown)
                    })
                    .await;
                window.request(Request::Back).await;
                open_after_trust(
                    &window.requests,
                    &mut window.snapshots,
                    reporting.root.clone(),
                    Some(first),
                    true,
                )
                .await;
                reporting.start(&mut window).await;

                // Codex in the workspace that is not shown waits for approval.
                let snapshot = window
                    .until("warning for the kept workspace", |window| {
                        reporting.status(&window.snapshot) == Some(AgentStatus::Running)
                            && window.warning() == Some((1, silent.workspace.clone()))
                    })
                    .await;
                let kept: Vec<_> = snapshot.kept.values().collect();
                assert_eq!(kept.len(), 1);
                assert_eq!(kept[0].workspace, silent.workspace);
                let issues = &kept[0].activity.as_ref().unwrap().activity.hooks_issues;
                assert_eq!(issues[0].terminal.session.panel, silent.panel);
                assert_eq!(
                    issues[0].issue,
                    cate_protocol::agent_rpc::AgentHooksIssue::NeedsApproval
                );
                assert_eq!(window.listed(), []);

                // The warning opens the workspace it names, which now shows
                // the same warning itself.
                window
                    .act(ThreadAction::AgentSettings(silent.workspace.clone()))
                    .await;
                window
                    .until("running Codex in the kept workspace", |window| {
                        reporting.status(&window.snapshot) == Some(AgentStatus::Running)
                            && window.warning() == Some((1, silent.workspace.clone()))
                    })
                    .await;
                assert_eq!(window.listed(), []);

                // Its turn ends there: a thread, once the wait lasted.
                reporting.report("Stop");
                window
                    .until("ended turn", |window| {
                        reporting.status(&window.snapshot) == Some(AgentStatus::Idle)
                    })
                    .await;
                let ended = Instant::now();
                let thread = (reporting.workspace.clone(), reporting.panel.clone());
                assert_eq!(window.listed(), []);
                window
                    .until("thread of the kept workspace", |window| {
                        window.listed() == [thread.clone()]
                    })
                    .await;
                let waited = ended.elapsed();
                assert!(
                    waited >= Duration::from_millis(1_400) && waited < Duration::from_secs(4),
                    "{waited:?}"
                );
                assert_eq!(window.warning(), Some((1, silent.workspace.clone())));

                // Opening it shows its workspace with the panel in place, and
                // the thread stays listed without another wait.
                window
                    .act(ThreadAction::Reveal(thread.0.clone(), thread.1.clone()))
                    .await;
                let Screen::Workspace {
                    folder,
                    document: Some(document),
                    ..
                } = &window.snapshot.screen
                else {
                    unreachable!()
                };
                assert_eq!(*folder, reporting.workspace);
                assert!(document.document.panels.contains_key(&reporting.panel));
                window
                    .until("same thread and warning after the switch", |window| {
                        window.listed() == [thread.clone()]
                            && window.warning() == Some((1, silent.workspace.clone()))
                    })
                    .await;
                let origin = Codex::serve(&root, &data, "r", true).await;
                fs::write(origin.root.join("note.md"), "on disk").unwrap();
                window.request(Request::Back).await;
                open_after_trust(
                    &window.requests,
                    &mut window.snapshots,
                    origin.root.clone(),
                    None,
                    true,
                )
                .await;
                origin.start(&mut window).await;
                window.until("both previous workspaces kept", |window| {
                    origin.status(&window.snapshot) == Some(AgentStatus::Running)
                        && [&silent.workspace, &reporting.workspace].iter().all(|wanted| {
                        window.snapshot.kept.values().any(|kept| {
                            &kept.workspace == *wanted && kept.connection == cate_desktop::OpenConnection::Connected
                        })
                    })
                }).await;
                let (editor_panel, editor, basis) = window.edit_at_hover_origin(&origin.workspace).await;
                let Screen::Workspace { document: Some(document), .. } = &window.snapshot.screen else {
                    unreachable!();
                };
                let original_epoch = document.layout.as_ref().unwrap().epoch.clone();
                let draft = |revision, text| EditorDraft {
                    folder: origin.workspace.clone(),
                    editor,
                    input: EditorDraftInput { revision, basis: basis.clone(), text, save: None },
                };
                // An edit that exceeds the editor's admitted limit cannot be
                // flushed. The hover must leave the origin on screen.
                window.drafts.send_modify(|drafts| {
                    drafts.insert(editor, draft(1, None));
                });
                assert!(!window.request_peek(&reporting.workspace).await.await.unwrap());
                assert!(matches!(&window.snapshots.borrow().screen,
                    Screen::Workspace { folder, .. } if folder == &origin.workspace));
                let stopped = root.join("closed");
                fs::create_dir(&stopped).unwrap();
                let closed_paths = WorkspacePaths::new(&stopped, &data).unwrap();
                assert!(!window.request_peek(&DesktopWorkspace::Local(stopped)).await.await.unwrap());
                assert!(!closed_paths.socket().exists());

                // Replacing an unaccepted hover leaves its destination untouched.
                let (shown, cancelled) = tokio::sync::oneshot::channel();
                drop(cancelled);
                window.request(Request::ShowKeptWorkspace {
                    workspace: silent.workspace.clone(),
                    shown,
                }).await;
                window.drafts.send_modify(|drafts| {
                    drafts.insert(editor, draft(2, Some("typed".into())));
                });
                let showing = window.request_peek(&reporting.workspace).await;
                window.drafts.send_modify(|drafts| {
                    drafts.insert(editor, draft(3, Some("typed while hovering".into())));
                });
                assert!(showing.await.unwrap());
                window.until("the uncancelled hover target", |window| {
                    matches!(&window.snapshot.screen,
                        Screen::Workspace { folder, document: Some(_), .. } if folder == &reporting.workspace)
                }).await;
                for destination in [&silent.workspace, &origin.workspace] {
                    assert!(window.request_peek(destination).await.await.unwrap());
                    window.until("the selected live workspace", |window| {
                        matches!(&window.snapshot.screen,
                            Screen::Workspace { folder, document: Some(_), .. } if folder == destination)
                    }).await;
                }
                let returned = window.until("the flushed draft after returning", |window| {
                    matches!(super::files_panel_test::panel_files(&window.snapshot.screen, &editor_panel),
                        Some(FilesScreen::Editor(_, editor))
                            if editor.dirty && editor.text.as_deref() == Some("typed while hovering"))
                }).await;
                let Screen::Workspace { document: Some(document), .. } = returned.screen else {
                    unreachable!();
                };
                assert_eq!(document.layout.as_ref().unwrap().epoch, original_epoch);
                assert_eq!(fs::read_to_string(origin.root.join("note.md")).unwrap(), "on disk");
                for codex in [&silent, &reporting, &origin] {
                    fs::write(codex.state.join("exit"), []).unwrap();
                }
                shutdown.send_replace(true);
                (silent, reporting, origin)
            });
            Box::pin(owner.drive(device.workspaces())).await.unwrap();
            let _runtimes = actions.await.unwrap();
            for mut child in device.finish_exit().await.unwrap() {
                if child.try_wait().unwrap().is_none() {
                    child.kill().unwrap();
                }
                child.wait().unwrap();
            }
        }),
    )
    .await
    .unwrap();
}
