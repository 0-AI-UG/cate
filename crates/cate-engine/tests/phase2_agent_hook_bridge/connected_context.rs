//! What the runtime reads for a line: only what flows to the panel, only in a
//! trusted project, and the files that connected editors share.

use super::{relation_prompt::relation_reply, *};
use cate_engine::DocumentHandle;
use cate_model::{
    AreaId, AreaPort, CanvasArea, CanvasId, CanvasItem, CanvasNote, CanvasSkill, CanvasSkillId,
    FilePath, NoteId, Rect, Relation, RelationEnd, RelationId,
};
use cate_protocol::{
    file_rpc::{EditText, OpenText, text},
    runtime_rpc::{SetWorkspaceSetting, WorkspaceSettingChange},
    trust_rpc,
};

const CANVAS: &str = "connected-canvas";

struct Workspace {
    peer: Peer,
    document: DocumentHandle,
    root: PathBuf,
    edits: u64,
}

fn panel(id: &str) -> PanelId {
    PanelId::new(id).unwrap()
}

fn line(from: RelationEnd, to: RelationEnd) -> Operation {
    let relation = Relation {
        from,
        to,
        from_side: None,
        to_side: None,
        waypoint: None,
    };
    let id = RelationId::new(relation_name(&relation)).unwrap();
    Operation::AddRelation { id, relation }
}

fn relation_name(relation: &Relation) -> String {
    let text = serde_json::to_string(&(&relation.from, &relation.to)).unwrap();
    text.chars().filter(char::is_ascii_alphanumeric).collect()
}

fn new_panel(id: &str, kind: PanelKind, fields: BTreeMap<String, Value>) -> Operation {
    Operation::CreatePanel {
        id: panel(id),
        panel: Panel {
            kind,
            title: id.into(),
            fields,
            canvas: None,
            worktree: None,
        },
        target: PlacementTarget::window(WindowId::main()),
    }
}

fn editor(id: &str, file: Option<&str>) -> Operation {
    let file = file.map(|file| json!(FilePath::Utf8(file.into())));
    let fields = file.map(|file| ("filePath".into(), file)).into_iter();
    new_panel(id, PanelKind::Editor, fields.collect())
}

fn note(id: &str, x: f64, text: &str) -> Operation {
    Operation::AddItem {
        canvas: CanvasId::new(CANVAS).unwrap(),
        item: CanvasItem::Note {
            id: NoteId::new(id).unwrap(),
            note: CanvasNote {
                rect: Rect {
                    x,
                    y: 60.0,
                    width: 160.0,
                    height: 80.0,
                },
                text: text.into(),
                author: None,
            },
        },
    }
}

fn note_end(id: &str) -> RelationEnd {
    RelationEnd::Note {
        id: NoteId::new(id).unwrap(),
    }
}

impl Workspace {
    async fn edit(&mut self, operations: Vec<Operation>) {
        let current = self.document.snapshot().await.unwrap();
        self.edits += 1;
        let mutation = DocumentMutation {
            epoch: current.epoch.clone(),
            base_sequence: current.sequence,
            key: OperationKey {
                client: ClientId::new("connected-context-fixture").unwrap(),
                counter: self.edits,
            },
            batch: Batch {
                operations,
                discard: Default::default(),
            },
        };
        self.document.apply(mutation).await.unwrap();
    }

    async fn trust(&mut self) {
        let current = self.peer.call::<trust_rpc::Snapshot>(&()).await;
        let change = TrustChange {
            expected: current.cursor,
            trusted: true,
        };
        self.peer.call::<trust_rpc::Change>(&change).await;
    }

    async fn connections(&mut self, on: bool) {
        let change = WorkspaceSettingChange {
            key: "panelRelationsEnabled".into(),
            value: json!(on),
        };
        self.peer.call::<SetWorkspaceSetting>(&change).await;
    }

    async fn preview(&mut self, id: &str) -> Reply {
        let request = agent::ContextPreviewRequest {
            panel: panel(id),
            draft: false,
        };
        let request = agent::PreviewContext::request(self.peer.next, &request).unwrap();
        relation_reply(&mut self.peer, request).await
    }

    async fn text(&mut self, id: &str) -> Option<String> {
        match self.preview(id).await {
            Reply::Ok(value) => value["text"].as_str().map(str::to_owned),
            Reply::Error(error) => panic!("no preview: {error:?}"),
        }
    }

    /// Replaces the start of an open file without saving it.
    async fn write(&mut self, file: &str, insert: &str) {
        let path = FilePath::Utf8(file.into());
        let head = self.peer.call::<OpenText>(&text::Open { path }).await;
        let edit = cate_model::TextEdit {
            expected: head.version,
            start: 0,
            delete_bytes: 0,
            insert: insert.into(),
        };
        let buffer = head.buffer;
        let head = self
            .peer
            .call::<EditText>(&text::Edit { buffer, edit })
            .await;
        assert!(head.dirty);
    }

    async fn wait_disk(&self, file: &str, expected: &str) {
        let path = self.root.join(file);
        timeout(Duration::from_secs(5), async {
            while fs::read_to_string(&path).ok().as_deref() != Some(expected) {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{file} holds {:?}", fs::read_to_string(&path)));
    }

    async fn file_of(&self, id: &str) -> Option<FilePath> {
        let snapshot = self.document.snapshot().await.unwrap();
        snapshot.document.panels[&panel(id)].editor_file_path()
    }

    /// The text of the terminal's screen once it shows `expected`.
    async fn wait_preview(&mut self, id: &str, expected: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let text = self.text(id).await.unwrap_or_default();
            if text.contains(expected) {
                return text;
            }
            assert!(Instant::now() < deadline, "{expected:?} is not in {text}");
            sleep(Duration::from_millis(50)).await;
        }
    }

    async fn type_in_shell(&mut self, id: &str, input: &[u8]) {
        let sessions = self.peer.call::<terminal::Sessions>(&()).await.sessions;
        let mut sessions = sessions.into_iter();
        let session = sessions.find(|info| info.id.panel == panel(id)).unwrap().id;
        let launch = terminal::ShellLaunchRequest {
            session: session.clone(),
            operation: 1,
            size: Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 0,
            palette: terminal::LaunchPalette {
                ansi: [[10, 20, 30]; 16],
                foreground: [232, 232, 232],
                background: [23, 23, 23],
                cursor: [222, 222, 222],
            },
        };
        let shell = self.peer.call::<terminal::Shell>(&launch).await;
        let terminal::LaunchOutcome::Started { terminal } = shell.launch.outcome else {
            panic!("the shell did not start: {shell:?}");
        };
        let command = terminal::TerminalCommand {
            epoch: session.epoch,
            sequence: 1,
            terminal,
            action: terminal::TerminalAction::Input {
                bytes: input.to_vec(),
            },
        };
        self.peer.call::<terminal::Control>(&command).await;
    }
}

/// A runtime of its own with the terminal `agent`, until `work` is done.
async fn workspace(work: impl AsyncFnOnce(&mut Workspace)) {
    timeout(Duration::from_secs(40), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        let home = fixture.root().join("home");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&home).unwrap();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let shell = TerminalShellProfile {
            preferred: Some(ShellCandidate {
                program: "/bin/sh".into(),
                args: vec!["-i".into()],
            }),
            fallbacks: vec![],
            home,
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        };
        let runtime = config
            .start_local_terminals_with_shell(shell)
            .await
            .unwrap();
        let document = runtime.document_handle().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let peer = connect_owner(&config).await;
        let mut workspace = Workspace {
            peer,
            document,
            root,
            edits: 0,
        };
        let terminal = new_panel("agent", PanelKind::Terminal, BTreeMap::new());
        workspace.edit(vec![terminal]).await;
        work(&mut workspace).await;
        drop(workspace);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("the connected workspace took too long")
}

#[tokio::test]
async fn an_agent_gets_what_flows_to_it_with_its_content_and_nothing_else() {
    workspace(async |workspace| {
        let skill = workspace.root.join(".cate/skills/review");
        fs::create_dir_all(&skill).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: review\ndescription: Reads a change twice.\n---\nBody\n",
        )
        .unwrap();
        let canvas = CanvasId::new(CANVAS).unwrap();
        let area = AreaId::new("zone").unwrap();
        let out = RelationEnd::Area {
            id: area.clone(),
            port: AreaPort::Out,
        };
        let skill_id = CanvasSkillId::new("skill").unwrap();
        let tabs = BTreeMap::from([("url".into(), json!("https://docs.example/start"))]);
        let agent: RelationEnd = panel("agent").into();
        workspace
            .edit(vec![
                Operation::CreatePanel {
                    id: panel("canvas"),
                    panel: Panel {
                        kind: PanelKind::Canvas,
                        title: "Canvas".into(),
                        fields: BTreeMap::new(),
                        canvas: Some(canvas.clone()),
                        worktree: None,
                    },
                    target: PlacementTarget::window(WindowId::main()),
                },
                Operation::AddItem {
                    canvas: canvas.clone(),
                    item: CanvasItem::Area {
                        id: area,
                        area: CanvasArea {
                            rect: Rect {
                                x: 0.0,
                                y: 0.0,
                                width: 400.0,
                                height: 300.0,
                            },
                            title: "Rules".into(),
                            worktree: None,
                            creation: 0,
                        },
                    },
                },
                note("inside", 20.0, "Use pnpm"),
                note("outside", 900.0, "A private thought"),
                Operation::AddItem {
                    canvas,
                    item: CanvasItem::Skill {
                        id: skill_id.clone(),
                        skill: CanvasSkill {
                            rect: Rect {
                                x: 700.0,
                                y: 0.0,
                                width: 200.0,
                                height: 60.0,
                            },
                            names: vec!["review".into(), "missing".into()],
                        },
                    },
                },
                new_panel("shell", PanelKind::Terminal, BTreeMap::new()),
                new_panel("aside", PanelKind::Terminal, BTreeMap::new()),
                new_panel("docs", PanelKind::Browser, tabs),
                editor("source", Some("src/a.ts")),
                line(note_end("inside"), out.clone()),
                line(out, agent.clone()),
                line(RelationEnd::Skill { id: skill_id }, agent.clone()),
                line(panel("shell").into(), agent.clone()),
                line(panel("docs").into(), agent.clone()),
                line(panel("source").into(), agent.clone()),
                line(agent, panel("aside").into()),
            ])
            .await;

        let refused = workspace.preview("agent").await;
        assert!(
            matches!(&refused, Reply::Error(error) if error.code == RpcErrorCode::Unauthorized),
            "nothing is read before the project is trusted: {refused:?}"
        );
        workspace.trust().await;
        workspace
            .type_in_shell("shell", b"echo from-$((40+2))-shell\r")
            .await;
        let text = workspace.wait_preview("agent", "from-42-shell").await;
        for shown in [
            "Use pnpm",
            "review",
            "Reads a change twice.",
            ".cate/skills/review/SKILL.md",
            "Skill \"missing\":\nIts files are missing",
            "* \"\" https://docs.example/start",
            "src/a.ts",
            "Your context flows to: \"aside\"",
        ] {
            assert!(text.contains(shown), "{shown:?} is missing in {text}");
        }
        assert!(!text.contains("A private thought"), "{text}");
        // Against the arrow nothing flows but what the line says.
        let aside = workspace.text("aside").await.unwrap();
        assert!(aside.contains("\"agent\""));
        for hidden in ["Use pnpm", "from-42-shell", "docs.example", "src/a.ts"] {
            assert!(!aside.contains(hidden), "{hidden:?} went two lines far");
        }
        assert!(!workspace.text("shell").await.unwrap().contains("Use pnpm"));

        let lines = workspace.document.snapshot().await.unwrap();
        let docs = RelationEnd::from(panel("docs"));
        let cut = lines.document.relations.iter();
        let cut = cut.filter(|(_, line)| line.from == docs);
        let cut = cut.map(|(id, _)| Operation::RemoveRelation { id: id.clone() });
        workspace.edit(cut.collect()).await;
        let text = workspace.text("agent").await.unwrap();
        assert!(
            !text.contains("docs.example"),
            "the removed line still gives"
        );

        workspace.connections(false).await;
        assert_eq!(workspace.text("agent").await, None);
    })
    .await;
}

#[tokio::test]
async fn an_editor_that_gives_context_saves_its_edits_and_others_do_not() {
    workspace(async |workspace| {
        for file in ["shared.txt", "own.txt"] {
            fs::write(workspace.root.join(file), "saved").unwrap();
        }
        workspace
            .edit(vec![
                editor("shared", Some("shared.txt")),
                editor("own", Some("own.txt")),
                line(panel("shared").into(), panel("agent").into()),
            ])
            .await;
        workspace.write("own.txt", "own ").await;
        workspace.write("shared.txt", "before trust ").await;
        workspace.trust().await;
        workspace
            .wait_disk("shared.txt", "before trust saved")
            .await;

        // While connections are off nothing is shared.
        workspace.connections(false).await;
        workspace.write("shared.txt", "off ").await;
        sleep(Duration::from_millis(600)).await;
        workspace
            .wait_disk("shared.txt", "before trust saved")
            .await;
        workspace.connections(true).await;
        workspace
            .wait_disk("shared.txt", "off before trust saved")
            .await;

        workspace.wait_disk("own.txt", "saved").await;

        // Through an area it is shared too, also with a terminal that takes
        // no context.
        let id = AreaId::new("api").unwrap();
        let area = CanvasArea {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 400.0,
                height: 300.0,
            },
            title: "API".into(),
            worktree: None,
            creation: 0,
        };
        let into = RelationEnd::Area {
            id: id.clone(),
            port: AreaPort::In,
        };
        workspace
            .edit(vec![
                Operation::SetRelationContextMode {
                    id: panel("agent"),
                    mode: cate_model::relations::RelationContextMode::Off,
                },
                Operation::CreatePanel {
                    id: panel("canvas"),
                    panel: Panel {
                        kind: PanelKind::Canvas,
                        title: "Canvas".into(),
                        fields: BTreeMap::new(),
                        canvas: Some(CanvasId::new(CANVAS).unwrap()),
                        worktree: None,
                    },
                    target: PlacementTarget::window(WindowId::main()),
                },
                Operation::AddItem {
                    canvas: CanvasId::new(CANVAS).unwrap(),
                    item: CanvasItem::Area {
                        id: id.clone(),
                        area,
                    },
                },
                line(panel("own").into(), into.clone()),
                line(into, panel("agent").into()),
            ])
            .await;
        workspace.wait_disk("own.txt", "own saved").await;
    })
    .await;
}

#[tokio::test]
async fn an_editor_without_a_file_gets_a_draft_once_it_gives_context() {
    workspace(async |workspace| {
        workspace.trust().await;
        workspace
            .edit(vec![editor("empty", None), editor("alone", None)])
            .await;
        workspace
            .edit(vec![line(panel("empty").into(), panel("agent").into())])
            .await;
        let deadline = Instant::now() + Duration::from_secs(5);
        let file = loop {
            if let Some(file) = workspace.file_of("empty").await {
                break file;
            }
            assert!(Instant::now() < deadline, "the editor got no draft");
            sleep(Duration::from_millis(20)).await;
        };
        let FilePath::Utf8(file) = file else {
            panic!("a draft has a plain name");
        };
        assert!(file.starts_with(".cate/tmp/") && file.ends_with(".md"));
        workspace.write(&file, "Written together").await;
        workspace.wait_disk(&file, "Written together").await;
        assert_eq!(workspace.file_of("alone").await, None);
    })
    .await;
}

#[tokio::test]
async fn a_preview_can_be_opened_from_a_draft_of_its_own() {
    workspace(async |workspace| {
        workspace.trust().await;
        workspace
            .edit(vec![
                editor("source", Some("src/a.ts")),
                line(panel("source").into(), panel("agent").into()),
            ])
            .await;
        let request = agent::ContextPreviewRequest {
            panel: panel("agent"),
            draft: true,
        };
        let preview = workspace.peer.call::<agent::PreviewContext>(&request).await;
        let Some(FilePath::Utf8(file)) = preview.file else {
            panic!("no draft was written");
        };
        assert!(file.starts_with(".cate/tmp/"));
        let written = fs::read_to_string(workspace.root.join(file)).unwrap();
        assert_eq!(Some(written), preview.text);
    })
    .await;
}
