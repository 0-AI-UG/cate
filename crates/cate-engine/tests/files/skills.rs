//! The skills of a workspace, through a runtime's own connection. GitHub is a
//! stand-in on this machine.

use super::{Peer, config, git, init_git, ok, rejected, run, serve};
use cate_engine::{DocumentHandle, EngineConfig, PanelDocumentGuard, TrustHandle};
use cate_model::{
    Batch, CanvasId, CanvasItem, CanvasSkill, CanvasSkillId, ClientId, Document, Operation, Panel,
    PanelId, PanelKind, PlacementTarget, Point, Relation, RelationEnd, RelationId, WindowId,
    skills::{SkillRepo, SkillSourceRef, SkillState, SkillToInstall, WorkspaceSkill},
};
use cate_protocol::{
    DocumentMutation, OperationKey, Reply, RpcErrorCode, repository_rpc as repo,
    runtime_rpc::{SetWorkspaceSetting, WorkspaceSettingChange},
    skill_rpc as skill,
    trust_rpc::TrustChange,
};
use cate_test_support::{GitHubStandIn, TestRun};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::oneshot, task::JoinHandle, time::Instant};

const PDF: &str = "---\nname: PDF tools\ndescription: Reads PDF files.\n---\n# PDF\n";
const PDF_IN_PLACE: &str = "---\nname: pdf-tools\ndescription: Reads PDF files.\n---\n# PDF\n";

struct Workspace {
    github: GitHubStandIn,
    root: PathBuf,
    config: EngineConfig,
    peer: Peer,
    trust: TrustHandle,
    document: DocumentHandle,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
    fixture: TestRun,
}

fn pdf() -> SkillToInstall {
    skill_of(
        "example/pdf-tools",
        "PDF tools",
        "example/skills",
        "tools/pdf",
    )
}

fn skill_of(id: &str, name: &str, repo: &str, path: &str) -> SkillToInstall {
    SkillToInstall {
        id: id.into(),
        name: name.into(),
        description: "Reads PDF files.".into(),
        source: SkillSourceRef {
            repo: repo.into(),
            reference: "main".into(),
            path: path.into(),
        },
    }
}

fn named(name: &str) -> skill::SkillNamed {
    skill::SkillNamed { name: name.into() }
}

fn repository(repo: &str) -> SkillRepo {
    SkillRepo::parse(repo).unwrap()
}

/// The files the packaged runtime carries.
fn with_own_skills(fixture: &TestRun, config: EngineConfig) -> EngineConfig {
    let bundle = fixture.root().join("bundle");
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let packaged = cate_foundation::package_engine_skills(&checkout).unwrap();
    fs::create_dir(&bundle).unwrap();
    fs::write(
        bundle.join(cate_foundation::ENGINE_SKILL_CATALOG),
        &packaged.catalog,
    )
    .unwrap();
    for (name, bytes) in &packaged.files {
        let path = bundle.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    config.with_bundled_skill_root(&bundle).unwrap()
}

async fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

impl Workspace {
    /// A workspace nobody trusted yet; `prepare` is its folder's content.
    async fn open(prepare: impl FnOnce(&Path, &GitHubStandIn)) -> Self {
        let (fixture, config) = config();
        let github = GitHubStandIn::start().unwrap();
        let config = with_own_skills(&fixture, config).with_github_stand_in(github.port());
        github
            .commit(
                "example/skills",
                1234,
                &[
                    ("README.md", "Skills"),
                    ("tools/pdf/SKILL.md", PDF),
                    ("tools/pdf/scripts/read.py", "print('pdf')\n"),
                    ("tools/pdf-old/SKILL.md", "---\nname: old\n---\n"),
                ],
            )
            .unwrap();
        prepare(config.runtime.workspace(), &github);
        Self::start(fixture, config, github).await
    }

    async fn trusted(prepare: impl FnOnce(&Path, &GitHubStandIn)) -> Self {
        let mut workspace = Self::open(prepare).await;
        workspace.set_trust(true).await;
        workspace
    }

    async fn start(fixture: TestRun, config: EngineConfig, github: GitHubStandIn) -> Self {
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let (trust, document) = (runtime.trust(), runtime.document_handle().clone());
        let (stop, task) = serve(runtime);
        Self {
            peer: Peer::open(&config, Some(1), false).await,
            root: config.runtime.workspace().to_owned(),
            config,
            github,
            trust,
            document,
            stop,
            task,
            fixture,
        }
    }

    async fn restart(self) -> Self {
        let Self {
            fixture,
            config,
            github,
            peer,
            stop,
            task,
            trust,
            document,
            root: _,
        } = self;
        // Each holds the runtime's lease.
        drop((peer, trust, document));
        stop.send(()).unwrap();
        task.await.unwrap();
        Self::start(fixture, config, github).await
    }

    async fn set_trust(&mut self, trusted: bool) {
        loop {
            let expected = self.trust.current().cursor;
            match self.trust.change(TrustChange { expected, trusted }).await {
                Ok(_) => break,
                // A trust worker is still busy with the refused calls.
                Err(cate_engine::TrustError::Capacity) => {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err(error) => panic!("trust did not change: {error:?}"),
            }
        }
        // The skills follow it.
        self.state(|state| state.trusted == trusted).await;
        if trusted {
            let entry = self.root.join(".cate/skills/cate-cli/SKILL.md");
            eventually("cate-cli is there", || entry.is_file()).await;
        }
    }

    /// The live list as soon as it is `done`.
    async fn state(
        &mut self,
        done: impl Fn(&cate_model::skills::WorkspaceSkills) -> bool,
    ) -> cate_model::skills::WorkspaceSkills {
        let mut after = None;
        let mut last = None;
        for _ in 0..50 {
            let update = ok::<skill::Installed>(&mut self.peer, &after).await;
            after = Some(update.cursor);
            if let Some(state) = update.skills {
                if done(&state) {
                    return state;
                }
                last = Some(state);
            }
        }
        panic!("the skills never came to that: {last:?}");
    }

    async fn skill(&mut self, name: &str) -> Option<WorkspaceSkill> {
        self.state(|_| true).await.get(name).cloned()
    }

    async fn setting(&mut self, key: &str, value: bool) {
        ok::<SetWorkspaceSetting>(
            &mut self.peer,
            &WorkspaceSettingChange {
                key: key.into(),
                value: json!(value),
            },
        )
        .await;
    }

    async fn install(&mut self, skill: &SkillToInstall) -> Reply {
        self.peer.call::<skill::Install>(skill).await
    }

    /// The refusal's text.
    async fn refused(&mut self, skill: &SkillToInstall) -> String {
        match self.install(skill).await {
            Reply::Error(cause) => cause.message,
            reply => panic!("installed after all: {reply:?}"),
        }
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.root.join(".cate/skills").join(name)
    }

    fn manifest(&self) -> serde_json::Value {
        let bytes = fs::read(self.root.join(".cate/skills.json"));
        bytes.map_or(json!(null), |bytes| serde_json::from_slice(&bytes).unwrap())
    }

    async fn edit(&self, operations: Vec<Operation>) -> Document {
        let snapshot = self.document.snapshot().await.unwrap();
        self.document
            .apply(DocumentMutation {
                epoch: snapshot.epoch.clone(),
                base_sequence: snapshot.sequence,
                key: OperationKey {
                    client: ClientId::new("skills-fixture").unwrap(),
                    counter: snapshot.sequence + 1,
                },
                batch: Batch {
                    operations,
                    discard: Default::default(),
                },
            })
            .await
            .unwrap();
        self.document.snapshot().await.unwrap().document.clone()
    }

    async fn end(self) {
        drop(self.peer);
        self.stop.send(()).unwrap();
        self.task.await.unwrap();
    }
}

#[test]
fn an_install_puts_one_copy_in_the_project_and_lists_where_it_came_from() {
    run(async {
        let mut workspace = Workspace::trusted(|_, _| ()).await;
        workspace.github.requests();
        assert_eq!(
            ok::<skill::Install>(&mut workspace.peer, &pdf()).await.name,
            "pdf-tools"
        );
        let folder = workspace.folder("pdf-tools");
        // The folder's name and the skill's are the same, as agents need it.
        assert_eq!(
            fs::read_to_string(folder.join("SKILL.md")).unwrap(),
            PDF_IN_PLACE
        );
        assert_eq!(
            fs::read_to_string(folder.join("scripts/read.py")).unwrap(),
            "print('pdf')\n"
        );
        assert_eq!(
            workspace.manifest(),
            json!({ "skills": [{
                "name": "pdf-tools",
                "description": "Reads PDF files.",
                "id": "example/pdf-tools",
                "source": { "repo": "example/skills", "ref": "main", "path": "tools/pdf" },
            }] })
        );
        for agent in [".claude", ".codex", ".agents", ".opencode", ".pi"] {
            assert!(!workspace.root.join(agent).exists(), "{agent}");
        }
        let skill = workspace.skill("pdf-tools").await.unwrap();
        assert_eq!(skill.state, SkillState::Installed);
        assert_eq!(skill.description, "Reads PDF files.");
        assert_eq!(Path::new(&skill.path), folder.join("SKILL.md"));
        // Only files of that one skill are read.
        let requests = workspace.github.requests();
        assert!(
            requests.iter().all(|path| !path.contains("pdf-old")),
            "{requests:?}"
        );
        workspace.end().await;
    });
}

#[test]
fn nothing_is_read_fetched_or_written_before_the_project_is_trusted() {
    run(async {
        let listed = json!({ "skills": [{
            "name": "pdf-tools", "description": "", "id": "example/pdf-tools",
            "source": { "repo": "example/skills", "ref": "main", "path": "tools/pdf" },
        }] });
        let mut workspace = Workspace::open(|root, _| {
            fs::create_dir_all(root.join(".cate/skills/mine")).unwrap();
            fs::write(
                root.join(".cate/skills/mine/SKILL.md"),
                "---\nname: mine\n---\n",
            )
            .unwrap();
            fs::write(root.join(".cate/skills.json"), listed.to_string()).unwrap();
        })
        .await;
        let state = workspace.state(|_| true).await;
        assert!(!state.trusted && state.skills.is_empty());
        let peer = &mut workspace.peer;
        let no = RpcErrorCode::Unauthorized;
        rejected(peer.call::<skill::Install>(&pdf()).await, no);
        rejected(peer.call::<skill::Uninstall>(&named("mine")).await, no);
        rejected(peer.call::<skill::Rescan>(&()).await, no);
        rejected(peer.call::<skill::Index>(&Default::default()).await, no);
        rejected(peer.call::<skill::Sources>(&()).await, no);
        let repo = repository("example/skills");
        rejected(peer.call::<skill::PreviewSource>(&repo).await, no);
        rejected(peer.call::<skill::AddSource>(&repo).await, no);
        rejected(peer.call::<skill::RestoreSources>(&()).await, no);
        assert_eq!(workspace.github.requests(), Vec::<String>::new());
        assert!(!workspace.folder("cate-cli").exists());
        assert!(!workspace.folder("pdf-tools").exists());

        // A visitor without a key of its own gets nothing of it either.
        let mut visitor = Peer::open(&workspace.config, None, false).await;
        rejected(visitor.call::<skill::Install>(&pdf()).await, no);

        // Trusted, the listed skill is fetched and the others are listed.
        workspace.set_trust(true).await;
        let there = |state: &cate_model::skills::WorkspaceSkills| {
            let skill = state.get("pdf-tools");
            skill.is_some_and(|skill| skill.state == SkillState::Installed)
        };
        let state = workspace.state(there).await;
        assert_eq!(state.get("mine").unwrap().state, SkillState::Installed);
        assert!(workspace.folder("pdf-tools/scripts/read.py").is_file());

        // Trust taken back ends it.
        workspace.set_trust(false).await;
        assert!(workspace.state(|_| true).await.skills.is_empty());
        rejected(workspace.install(&pdf()).await, RpcErrorCode::Unauthorized);
        workspace.end().await;
    });
}

#[test]
fn unsafe_and_oversized_skills_are_refused_and_leave_nothing_behind() {
    run(async {
        let mut workspace = Workspace::trusted(|_, github| {
            let entry = "---\nname: bad\n---\n";
            for repo in ["bad/link", "bad/large", "bad/damaged", "bad/cut"] {
                let files = [("s/SKILL.md", entry), ("s/data", "data")];
                github.commit(repo, 1, &files).unwrap();
            }
            github.link("bad/link", "s/out", "/etc/passwd").unwrap();
            github.claim_size("bad/large", "s/data", 5 * 1024 * 1024);
            github.damage("bad/damaged", "s/data");
            github.truncate("bad/cut");
            github
                .commit(
                    "bad/name",
                    1,
                    &[("s/SKILL.md", entry), ("s/../../out", "x")],
                )
                .unwrap();
            github
                .commit("bad/none", 1, &[("s/README.md", "x")])
                .unwrap();
        })
        .await;
        let mut expect = Vec::new();
        for (repo, reason) in [
            (
                "link",
                "The skill has a link in it, out. Cate installs none.",
            ),
            ("large", "The skill is too large."),
            ("damaged", "s/data in bad/damaged arrived damaged."),
            ("cut", "bad/cut is too large."),
            ("name", "The skill has an unsafe file name, \"../../out\"."),
            ("none", "No SKILL.md found in skill source"),
            (
                "missing",
                "GitHub has no bad/missing, or no such branch in it, or it is private.",
            ),
        ] {
            let skill = skill_of(repo, repo, &format!("bad/{repo}"), "s");
            assert_eq!(workspace.refused(&skill).await, reason);
            assert!(!workspace.folder(repo).exists());
            expect.push((repo, reason));
        }
        assert_eq!(workspace.manifest(), json!(null));
        assert!(!workspace.root.join("out").exists());
        // Everyone sees what failed and why.
        let state = workspace.state(|_| true).await;
        for (name, reason) in expect {
            let skill = state.get(name).unwrap();
            assert_eq!(skill.state, SkillState::Failed(reason.into()));
        }
        // A failed one can be cleared from the list.
        ok::<skill::Uninstall>(&mut workspace.peer, &named("link")).await;
        assert!(workspace.skill("link").await.is_none());

        // What is no name, repository or path never reaches GitHub.
        workspace.github.requests();
        for (name, repo, path) in [
            ("ok", "../../etc", "s"),
            ("ok", "a/b/c", "s"),
            ("ok", "bad/link", "../s"),
            ("ok", "bad/link", "/s"),
            ("", "bad/link", "s"),
        ] {
            let skill = skill_of("id", name, repo, path);
            rejected(
                workspace.install(&skill).await,
                RpcErrorCode::InvalidRequest,
            );
        }
        for name in ["..", "../skills", "a/b", ""] {
            let reply = workspace.peer.call::<skill::Uninstall>(&named(name)).await;
            rejected(reply, RpcErrorCode::InvalidRequest);
        }
        assert_eq!(workspace.github.requests(), Vec::<String>::new());
        workspace.end().await;
    });
}

#[test]
fn a_taken_folder_is_refused_and_an_update_keeps_a_persons_files() {
    run(async {
        let mut workspace = Workspace::trusted(|root, _| {
            fs::create_dir_all(root.join(".cate/skills/pdf-tools")).unwrap();
            fs::write(root.join(".cate/skills/pdf-tools/notes.txt"), "mine").unwrap();
        })
        .await;
        let taken = "Another skill named pdf-tools is already in this workspace";
        workspace.github.requests();
        assert_eq!(workspace.refused(&pdf()).await, taken);
        assert_eq!(workspace.github.requests(), Vec::<String>::new());
        let folder = workspace.folder("pdf-tools");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        fs::remove_dir_all(&folder).unwrap();

        ok::<skill::Install>(&mut workspace.peer, &pdf()).await;
        let mut other = pdf();
        other.id = "other/pdf-tools".into();
        assert_eq!(workspace.refused(&other).await, taken);

        fs::write(folder.join("mine.txt"), "mine").unwrap();
        // An update that fails leaves the skill as it was.
        workspace.github.refuse(Some(500));
        assert_eq!(
            workspace.refused(&pdf()).await,
            "GitHub answered 500 for example/skills."
        );
        let skill = workspace.skill("pdf-tools").await.unwrap();
        assert_eq!(skill.state, SkillState::Installed);
        assert!(folder.join("scripts/read.py").is_file());

        workspace.github.refuse(None);
        let next = PDF.replace("# PDF", "# PDF 2");
        let files = [("tools/pdf/SKILL.md", next.as_str())];
        workspace
            .github
            .commit("example/skills", 1, &files)
            .unwrap();
        ok::<skill::Install>(&mut workspace.peer, &pdf()).await;
        let text = fs::read_to_string(folder.join("SKILL.md")).unwrap();
        assert!(text.contains("# PDF 2"));
        assert_eq!(fs::read(folder.join("mine.txt")).unwrap(), b"mine");
        workspace.end().await;
    });
}

#[test]
fn a_list_that_cannot_be_written_takes_the_files_back() {
    run(async {
        let mut workspace = Workspace::trusted(|_, _| ()).await;
        let list = workspace.root.join(".cate/skills.json");
        let conflict = "<<<<<<< ours\n{}\n";
        fs::write(&list, conflict).unwrap();
        assert_eq!(
            workspace.refused(&pdf()).await,
            ".cate/skills.json is not valid JSON. Repair or delete it first."
        );
        assert!(!workspace.folder("pdf-tools").exists());
        assert_eq!(fs::read_to_string(&list).unwrap(), conflict);
        workspace.end().await;
    });
}

#[test]
fn installing_shows_on_every_client_and_twice_installs_once() {
    run(async {
        let mut workspace = Workspace::trusted(|_, _| ()).await;
        let mut second = Peer::open(&workspace.config, Some(2), false).await;
        workspace.github.requests();
        workspace.github.hold(true);
        let first = workspace.peer.send::<skill::Install>(&pdf()).await;
        let again = second.send::<skill::Install>(&pdf()).await;

        let mut watcher = Peer::open(&workspace.config, Some(3), false).await;
        let mut after = None;
        loop {
            let update = ok::<skill::Installed>(&mut watcher, &after).await;
            after = Some(update.cursor);
            let skill = update.skills.unwrap().get("pdf-tools").cloned();
            if skill.is_some_and(|skill| skill.state == SkillState::Installing) {
                break;
            }
        }
        let mut other = pdf();
        other.id = "other/pdf-tools".into();
        rejected(
            watcher.call::<skill::Install>(&other).await,
            RpcErrorCode::Conflict,
        );
        rejected(
            watcher.call::<skill::Uninstall>(&named("pdf-tools")).await,
            RpcErrorCode::Conflict,
        );
        workspace.github.hold(false);
        let (id, reply) = workspace.peer.receive().await;
        assert!(id == first && matches!(reply, Reply::Ok(_)), "{reply:?}");
        let (id, reply) = second.receive().await;
        assert!(id == again && matches!(reply, Reply::Ok(_)), "{reply:?}");
        let update = ok::<skill::Installed>(&mut watcher, &after).await;
        let skill = update.skills.unwrap().get("pdf-tools").cloned().unwrap();
        assert_eq!(skill.state, SkillState::Installed);
        let requests = workspace.github.requests();
        let reads = requests.iter().filter(|path| path.ends_with("read.py"));
        assert_eq!(reads.count(), 1, "{requests:?}");
        drop((second, watcher));
        workspace.end().await;
    });
}

#[test]
fn uninstalling_deletes_the_folder_and_takes_it_off_every_canvas() {
    run(async {
        let mut workspace = Workspace::trusted(|_, _| ()).await;
        ok::<skill::Install>(&mut workspace.peer, &pdf()).await;
        fs::write(workspace.folder("pdf-tools/mine.txt"), "mine").unwrap();
        let panel = |id: &str, canvas: Option<&str>| Operation::CreatePanel {
            id: PanelId::new(id).unwrap(),
            panel: Panel {
                kind: canvas.map_or(PanelKind::Surface, |_| PanelKind::Canvas),
                title: id.into(),
                canvas: canvas.map(|canvas| CanvasId::new(canvas).unwrap()),
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::window(WindowId::main()),
        };
        let skill = |canvas: &str, id: &str, names: &[&str]| Operation::AddItem {
            canvas: CanvasId::new(canvas).unwrap(),
            item: CanvasItem::Skill {
                id: CanvasSkillId::new(id).unwrap(),
                skill: CanvasSkill {
                    rect: CanvasSkill::new_rect(Point { x: 0.0, y: 0.0 }),
                    names: names.iter().map(|name| (*name).to_owned()).collect(),
                },
            },
        };
        let line = |id: &str, from: &str| Operation::AddRelation {
            id: RelationId::new(id).unwrap(),
            relation: Relation {
                from: RelationEnd::Skill {
                    id: CanvasSkillId::new(from).unwrap(),
                },
                to: PanelId::new("agent").unwrap().into(),
                from_side: None,
                to_side: None,
                waypoint: None,
            },
        };
        let before = workspace
            .edit(vec![
                panel("agent", None),
                panel("one", Some("one")),
                panel("two", Some("two")),
                skill("one", "card", &["pdf-tools"]),
                skill("two", "list", &["review", "pdf-tools"]),
                line("card-line", "card"),
                line("list-line", "list"),
            ])
            .await;
        assert_eq!(before.skill_placements("pdf-tools").len(), 2);

        ok::<skill::Uninstall>(&mut workspace.peer, &named("pdf-tools")).await;
        assert!(!workspace.folder("pdf-tools").exists());
        assert_eq!(workspace.manifest(), json!({ "skills": [] }));
        assert!(workspace.skill("pdf-tools").await.is_none());
        let after = workspace
            .document
            .snapshot()
            .await
            .unwrap()
            .document
            .clone();
        assert_eq!(after.skill_placements("pdf-tools"), []);
        // The list keeps its other skill and its line.
        assert_eq!(after.skill_placements("review").len(), 1);
        let lines: Vec<_> = after.relations.keys().map(|id| id.as_str()).collect();
        assert_eq!(lines, ["list-line"]);

        let reply = workspace
            .peer
            .call::<skill::Uninstall>(&named("pdf-tools"))
            .await;
        rejected(reply, RpcErrorCode::Gone);
        workspace.end().await;
    });
}

#[test]
fn cates_own_skill_is_kept_while_the_setting_is_on_and_is_no_catalog_entry() {
    run(async {
        let mut workspace = Workspace::trusted(|root, _| {
            init_git(root);
            let old = root.join(".claude/skills/pdf");
            fs::create_dir_all(&old).unwrap();
            fs::write(old.join("SKILL.md"), "old").unwrap();
        })
        .await;
        let entry = workspace.folder("cate-cli/SKILL.md");
        let own = fs::read_to_string(&entry).unwrap();
        assert!(own.contains("name: cate-cli"));
        assert!(workspace.folder("cate-cli/references/agents.md").is_file());
        assert!(workspace.state(|_| true).await.skills.is_empty());
        let index = ok::<skill::Index>(&mut workspace.peer, &Default::default()).await;
        assert!(index.skills.iter().all(|row| row.skill.name != "cate-cli"));
        assert!(
            index
                .skills
                .iter()
                .any(|row| row.first_party && row.skill.name == "cate-theme")
        );
        let cli = skill_of(
            "cate/cate-cli",
            "cate-cli",
            "0-AI-UG/cate",
            "skills/cate-cli",
        );
        assert_eq!(
            workspace.refused(&cli).await,
            "cate-cli comes with Cate and is always there"
        );

        // Worktrees get it, and it goes and comes with the setting.
        let commit = ok::<repo::Status>(&mut workspace.peer, &())
            .await
            .head
            .unwrap();
        ok::<repo::CreateWorktree>(
            &mut workspace.peer,
            &repo::CreateWorktreeRequest {
                name: "side".into(),
                commit,
            },
        )
        .await;
        let copy = workspace
            .root
            .join(".cate/worktrees/side/.cate/skills/cate-cli/SKILL.md");
        assert_eq!(fs::read_to_string(&copy).unwrap(), own);
        for key in ["cliSkillEnabled", "cliEnabled"] {
            workspace.setting(key, false).await;
            eventually("cate-cli is gone", || !entry.exists() && !copy.exists()).await;
            workspace.setting(key, true).await;
            eventually("cate-cli is back", || entry.exists() && copy.exists()).await;
        }

        // A copy a person changed is theirs.
        fs::write(&entry, "edited").unwrap();
        workspace.setting("cliSkillEnabled", false).await;
        eventually("the copy is gone", || !copy.exists()).await;
        assert_eq!(fs::read_to_string(&entry).unwrap(), "edited");
        // So are the folders of the old system.
        let old = workspace.root.join(".claude/skills/pdf/SKILL.md");
        assert_eq!(fs::read_to_string(old).unwrap(), "old");
        workspace.end().await;
    });
}

#[test]
fn worktrees_hold_the_projects_skills_and_keep_what_a_person_changed() {
    run(async {
        let mut workspace = Workspace::trusted(|root, _| {
            init_git(root);
            let side = root.parent().unwrap().join("side");
            git(
                root,
                &["worktree", "add", "-b", "side", side.to_str().unwrap()],
            );
        })
        .await;
        let side = workspace.root.parent().unwrap().join("side/.cate/skills");
        ok::<skill::Install>(&mut workspace.peer, &pdf()).await;
        let copy = side.join("pdf-tools/SKILL.md");
        eventually("the worktree has it", || copy.is_file()).await;
        assert_eq!(fs::read_to_string(&copy).unwrap(), PDF_IN_PLACE);

        // An update reaches it, unless a person changed the copy.
        let next = PDF.replace("# PDF", "# PDF 2");
        let files = [("tools/pdf/SKILL.md", next.as_str())];
        workspace
            .github
            .commit("example/skills", 1, &files)
            .unwrap();
        ok::<skill::Install>(&mut workspace.peer, &pdf()).await;
        eventually("the copy is current", || {
            fs::read_to_string(&copy).is_ok_and(|text| text.contains("# PDF 2"))
        })
        .await;
        fs::write(&copy, "edited").unwrap();
        ok::<skill::Uninstall>(&mut workspace.peer, &named("pdf-tools")).await;
        assert_eq!(fs::read_to_string(&copy).unwrap(), "edited");
        workspace.end().await;
    });
}

#[test]
fn a_skill_made_by_hand_is_listed_by_its_own_words() {
    run(async {
        let mut workspace = Workspace::trusted(|_, _| ()).await;
        let folder = workspace.folder("review");
        fs::create_dir_all(&folder).unwrap();
        let entry = "---\nname: Careful review\ndescription: >\n  Looks\n  twice.\n---\n";
        fs::write(folder.join("SKILL.md"), entry).unwrap();
        fs::create_dir_all(workspace.folder("empty")).unwrap();
        std::os::unix::fs::symlink("/etc", workspace.folder("linked")).unwrap();
        ok::<skill::Rescan>(&mut workspace.peer, &()).await;
        let state = workspace.state(|_| true).await;
        let names: Vec<_> = state.skills.iter().map(|skill| &skill.name).collect();
        assert_eq!(names, ["review"]);
        let skill = &state.skills[0];
        assert_eq!(skill.title, "Careful review");
        assert_eq!(skill.description, "Looks twice.");
        assert_eq!(
            (&skill.origin, &skill.state),
            (&None, &SkillState::Installed)
        );
        workspace.end().await;
    });
}

#[test]
fn a_listed_skill_that_cannot_be_fetched_stays_listed_until_it_can() {
    run(async {
        let row = |name: &str, repo: &str| {
            json!({ "name": name, "description": "From the list", "id": name,
                "source": { "repo": repo, "ref": "main", "path": "tools/pdf" } })
        };
        let list = json!({ "skills": [
            row("pdf", "example/skills"),
            row("gone", "example/gone"),
            // Rows another machine cannot have written.
            row("../out", "example/skills"),
            row("bad", "../../etc"),
            { "name": "old", "directory": "x", "provider": "codex" },
        ] });
        let mut workspace = Workspace::trusted(|root, _| {
            fs::create_dir_all(root.join(".cate")).unwrap();
            fs::write(root.join(".cate/skills.json"), list.to_string()).unwrap();
        })
        .await;
        let settled = |state: &cate_model::skills::WorkspaceSkills| {
            state.skills.len() == 2
                && state.skills.iter().all(|skill| {
                    matches!(skill.state, SkillState::Installed | SkillState::Failed(_))
                })
        };
        let state = workspace.state(settled).await;
        assert_eq!(state.get("pdf").unwrap().state, SkillState::Installed);
        let gone = state.get("gone").unwrap();
        assert!(
            matches!(&gone.state, SkillState::Failed(cause) if cause.contains("no example/gone"))
        );
        assert_eq!(gone.description, "From the list");

        // Opened again, the missing one is tried again.
        let files = [("tools/pdf/SKILL.md", PDF)];
        workspace.github.commit("example/gone", 1, &files).unwrap();
        let mut workspace = workspace.restart().await;
        let state = workspace
            .state(|state| {
                settled(state) && state.get("gone").unwrap().state == SkillState::Installed
            })
            .await;
        assert_eq!(state.skills.len(), 2);
        assert!(workspace.folder("gone/SKILL.md").is_file());
        workspace.end().await;
    });
}

#[test]
fn repositories_are_added_removed_and_brought_back() {
    run(async {
        let index = json!({ "skills": [
            { "id": "acme/one", "name": "One", "description": "First",
              "source": { "repo": "acme/skills", "ref": "main", "path": "one" }, "stars": 7 },
            { "id": "bad", "name": "Bad", "source": { "repo": "../x", "ref": "main", "path": "" } },
        ] });
        let mut workspace = Workspace::trusted(|_, github| {
            github.publish_index(&index);
            github
                .commit("example/none", 1, &[("README.md", "x")])
                .unwrap();
            github
                .commit(
                    "acme/skills",
                    7,
                    &[("one/SKILL.md", "---\nname: One\n---\n")],
                )
                .unwrap();
        })
        .await;
        async fn ids(workspace: &mut Workspace) -> Vec<String> {
            let page = ok::<skill::Index>(&mut workspace.peer, &Default::default()).await;
            assert!(page.next.is_none());
            page.skills
                .into_iter()
                .map(|entry| entry.skill.name)
                .collect()
        }
        assert_eq!(ids(&mut workspace).await, ["cate-theme", "One"]);

        let preview =
            ok::<skill::PreviewSource>(&mut workspace.peer, &repository("example/skills")).await;
        assert_eq!((preview.stars, preview.skills.len()), (Some(1234), 2));
        assert!(preview.skills.iter().all(|skill| !skill.in_catalog));
        let known =
            ok::<skill::PreviewSource>(&mut workspace.peer, &repository("acme/skills")).await;
        assert!(known.skills.iter().all(|skill| skill.in_catalog));
        let empty =
            ok::<skill::PreviewSource>(&mut workspace.peer, &repository("example/none")).await;
        assert!(empty.skills.is_empty());
        rejected(
            workspace
                .peer
                .call::<skill::PreviewSource>(&repository("example/gone"))
                .await,
            RpcErrorCode::Gone,
        );

        workspace.github.requests();
        ok::<skill::AddSource>(&mut workspace.peer, &repository("example/skills")).await;
        assert_eq!(
            ids(&mut workspace).await,
            ["cate-theme", "One", "old", "PDF tools"]
        );
        // The preview was the read.
        assert_eq!(workspace.github.requests(), Vec::<String>::new());

        // One that cannot be read stays, with the reason, also asked again.
        ok::<skill::AddSource>(&mut workspace.peer, &repository("example/gone")).await;
        let sources = ok::<skill::Sources>(&mut workspace.peer, &()).await;
        let row = |repo: &str| {
            let mut added = sources.added.iter();
            added
                .find(|source| source.repo.repo == repo)
                .unwrap()
                .error
                .clone()
        };
        assert_eq!(row("example/skills"), None);
        assert!(row("example/gone").unwrap().contains("no example/gone"));
        workspace.github.requests();
        ok::<skill::Sources>(&mut workspace.peer, &()).await;
        assert_eq!(workspace.github.requests(), Vec::<String>::new());
        workspace
            .github
            .commit("example/gone", 1, &[("SKILL.md", "---\nname: Back\n---\n")])
            .unwrap();
        let again = skill::SkillIndexRequest {
            refresh: true,
            after: None,
        };
        let page = ok::<skill::Index>(&mut workspace.peer, &again).await;
        assert!(page.skills.iter().any(|entry| entry.skill.name == "Back"));

        // Cate's own repositories go too, and what is installed stays.
        ok::<skill::Install>(&mut workspace.peer, &pdf()).await;
        for repo in [
            "Example/Skills",
            "example/gone",
            "acme/skills",
            "0-AI-UG/cate",
        ] {
            let named = skill::SkillSourceNamed { repo: repo.into() };
            ok::<skill::RemoveSource>(&mut workspace.peer, &named).await;
        }
        assert_eq!(ids(&mut workspace).await, Vec::<String>::new());
        let sources = ok::<skill::Sources>(&mut workspace.peer, &()).await;
        assert!(sources.added.is_empty());
        assert_eq!(sources.removed, ["acme/skills", "0-AI-UG/cate"]);
        assert!(workspace.folder("pdf-tools/SKILL.md").is_file());

        // By name, all at once, and kept over a restart.
        ok::<skill::AddSource>(&mut workspace.peer, &repository("acme/skills")).await;
        assert_eq!(ids(&mut workspace).await, ["One"]);
        let mut workspace = workspace.restart().await;
        assert_eq!(ids(&mut workspace).await, ["One"]);
        ok::<skill::RestoreSources>(&mut workspace.peer, &()).await;
        assert_eq!(ids(&mut workspace).await, ["cate-theme", "One"]);
        workspace.end().await;
    });
}

#[test]
fn without_the_published_index_the_one_of_this_build_is_used() {
    run(async {
        let mut workspace = Workspace::trusted(|_, _| ()).await;
        let mut names = 0;
        let mut request = skill::SkillIndexRequest::default();
        loop {
            let page = ok::<skill::Index>(&mut workspace.peer, &request).await;
            names += page.skills.len();
            request.after = page.next;
            if request.after.is_none() {
                break;
            }
        }
        assert!(names > 100, "{names}");
        let requests = workspace.github.requests();
        let index = requests
            .iter()
            .filter(|path| path.ends_with("skills-index.json"));
        assert_eq!(index.count(), 1, "{requests:?}");
        workspace.end().await;
    });
}
