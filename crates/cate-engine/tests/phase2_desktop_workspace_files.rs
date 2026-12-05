#![cfg(unix)]

use cate_client::{DocumentConnectionState, TrustState, WorkspaceSearchFailure, WorkspaceSearchId};
use cate_desktop::{
    DocumentTransportProgress, LocalDocumentSession, LocalReconnectProgress, LocalReconnectSession,
};
use cate_engine::{EngineConfig, PanelDocumentGuard};
use cate_model::ClientId;
use cate_protocol::{
    ClientDeclaration,
    file_rpc::{
        CreateEntryRequest, FilePath,
        search::{Search, SearchMode},
    },
};
use cate_test_support::TestRun;
use std::{fs, path::Path, process::Command, sync::Arc, time::Duration};
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};

struct Workspace {
    _fixture: TestRun,
    config: EngineConfig,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Workspace {
    async fn start(files: &[(&str, &[u8])]) -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        for (path, contents) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        Self {
            _fixture: fixture,
            config,
            stop,
            task,
        }
    }

    async fn connect(&self, name: &str, key: u8) -> LocalReconnectSession {
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new(name).unwrap()),
            self.config.runtime.socket(),
            ClientDeclaration {
                public_key: vec![key],
                name: name.into(),
                features: vec![],
            },
        );
        client.enable_trust().unwrap();
        timeout(Duration::from_secs(8), async {
            while client.session().core().state() != DocumentConnectionState::Live
                || !(client.session().workspace_ready()
                    || client.session().trust().unwrap().state() == TrustState::AwaitingDecision)
            {
                client.step().await.unwrap();
            }
            if client.session().trust().unwrap().state() == TrustState::AwaitingDecision {
                client.decide_trust(true).unwrap();
            }
            while !client.session().workspace_ready() {
                client.step().await.unwrap();
            }
            assert_eq!(
                client.session().trust().unwrap().state(),
                TrustState::Trusted
            );
        })
        .await
        .unwrap_or_else(|_| panic!("workspace did not connect: {:?}", client.failure()));
        client
    }

    async fn stop(self) {
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(8), self.task)
            .await
            .expect("workspace shutdown deadline")
            .unwrap();
    }
}

fn path(path: &str) -> FilePath {
    FilePath::Utf8(path.into())
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

async fn search_worktrees() -> Workspace {
    let workspace = Workspace::start(&[("README.md", b"fixture")]).await;
    let root = workspace.config.runtime.workspace();
    git(root, &["init", "-b", "main"]);
    git(root, &["add", "--", "README.md"]);
    git(root, &["commit", "-m", "Seed fixture", "--", "README.md"]);
    git(root, &["worktree", "add", "-b", "first", "checkout-a"]);
    git(root, &["worktree", "add", "-b", "second", "checkout-b"]);
    for (name, contents) in [
        ("checkout-a/first.txt", "needle"),
        ("checkout-a/outside-second-query.txt", "other"),
        ("checkout-b/second.txt", "other"),
        ("checkout-b/outside-first-query.txt", "needle"),
    ] {
        fs::write(root.join(name), contents).unwrap();
    }
    workspace
}

fn scoped_content_search(scope: &str, query: &str) -> Search {
    Search {
        query: query.into(),
        mode: SearchMode::Content,
        case_sensitive: true,
        max_matches: 8,
        scope: Some(path(scope)),
        excludes: Vec::new(),
        respect_ignore: true,
        is_regex: false,
        whole_word: false,
        includes: Vec::new(),
    }
}

async fn await_search_control_reply(client: &mut LocalReconnectSession) {
    timeout(Duration::from_secs(3), async {
        while client.step().await.unwrap()
            != LocalReconnectProgress::Document(DocumentTransportProgress::WorkspaceSearchReceived)
        {
        }
    })
    .await
    .expect("the native runtime must acknowledge the search control request");
    assert!(
        client
            .take_workspace_search_update(cate_desktop::FilesView::new(1))
            .is_none(),
        "admission and cancellation replies must not deliver result rows",
    );
}

async fn finish_content_search(
    client: &mut LocalReconnectSession,
    search: WorkspaceSearchId,
) -> Vec<(FilePath, String)> {
    timeout(Duration::from_secs(3), async {
        let mut rows = Vec::new();
        loop {
            client.step().await.unwrap();
            if let Some(update) =
                client.take_workspace_search_update(cate_desktop::FilesView::new(1))
            {
                assert_eq!(update.search, search);
                let batch = update
                    .result
                    .expect("scoped search must finish successfully");
                rows.extend(batch.matches.into_iter().map(|matched| {
                    let content = matched
                        .content
                        .expect("content search must return a snippet");
                    (matched.path, content.snippet)
                }));
                if batch.done {
                    return rows;
                }
            }
        }
    })
    .await
    .expect("the scoped search must deliver its final batch")
}

#[tokio::test]
async fn two_worktree_search_owners_receive_only_their_rows_and_cancel_independently() {
    let workspace = search_worktrees().await;
    let mut first = workspace.connect("search-checkout-a", 1).await;
    let mut second = workspace.connect("search-checkout-b", 2).await;
    let search_a = first
        .start_workspace_search(
            cate_desktop::FilesView::new(1),
            scoped_content_search("checkout-a", "needle"),
        )
        .unwrap();
    await_search_control_reply(&mut first).await;
    let search_b = second
        .start_workspace_search(
            cate_desktop::FilesView::new(1),
            scoped_content_search("checkout-b", "other"),
        )
        .unwrap();
    await_search_control_reply(&mut second).await;

    assert_eq!(
        finish_content_search(&mut first, search_a).await,
        [(
            FilePath::UnixBytes(b"checkout-a/first.txt".to_vec()),
            "needle".into()
        )]
    );
    await_search_control_reply(&mut first).await;

    let cleared = first
        .start_workspace_search(
            cate_desktop::FilesView::new(1),
            scoped_content_search("checkout-a", "needle"),
        )
        .unwrap();
    await_search_control_reply(&mut first).await;
    assert!(first.cancel_workspace_search(cate_desktop::FilesView::new(1)));
    let cancelled = first
        .take_workspace_search_update(cate_desktop::FilesView::new(1))
        .unwrap();
    assert_eq!(cancelled.search, cleared);
    assert!(matches!(
        cancelled.result,
        Err(WorkspaceSearchFailure::Cancelled)
    ));
    await_search_control_reply(&mut first).await;

    assert_eq!(
        finish_content_search(&mut second, search_b).await,
        [(
            FilePath::UnixBytes(b"checkout-b/second.txt".to_vec()),
            "other".into()
        )]
    );
    first.stop();
    second.stop();
    workspace.stop().await;
}

#[tokio::test]
#[ignore = "gap: files-search-independent-scopes"]
async fn two_scoped_searches_keep_independent_streams_on_one_workspace() {
    let workspace = search_worktrees().await;
    let mut client = workspace.connect("two-search-scopes", 1).await;
    let first = client
        .start_workspace_search(
            cate_desktop::FilesView::new(1),
            scoped_content_search("checkout-a", "needle"),
        )
        .unwrap();
    await_search_control_reply(&mut client).await;

    let second = client
        .start_workspace_search(
            cate_desktop::FilesView::new(1),
            scoped_content_search("checkout-b", "other"),
        )
        .unwrap();
    let mut first_rows = Vec::new();
    let mut second_rows = Vec::new();
    let mut first_done = false;
    let mut second_done = false;
    let received = timeout(Duration::from_secs(3), async {
        while !(first_done && second_done) {
            client.step().await.unwrap();
            if let Some(update) =
                client.take_workspace_search_update(cate_desktop::FilesView::new(1))
            {
                let batch = update.result.expect("both searches must be admitted");
                let (rows, done) = if update.search == first {
                    (&mut first_rows, &mut first_done)
                } else {
                    assert_eq!(update.search, second);
                    (&mut second_rows, &mut second_done)
                };
                rows.extend(batch.matches.into_iter().map(|matched| {
                    let content = matched
                        .content
                        .expect("content search must return a snippet");
                    (matched.path, content.snippet)
                }));
                *done = batch.done;
            }
        }
    })
    .await;
    client.stop();
    workspace.stop().await;

    assert!(second_done, "fixture did not complete the second search");
    assert_eq!(
        second_rows,
        [(
            FilePath::UnixBytes(b"checkout-b/second.txt".to_vec()),
            "other".into()
        )]
    );
    assert_eq!(
        first_rows,
        [(
            FilePath::UnixBytes(b"checkout-a/first.txt".to_vec()),
            "needle".into()
        )],
        "starting the second scope must preserve the first result stream",
    );
    assert!(received.is_ok(), "both named search streams must finish");
}

#[tokio::test]
#[ignore = "gap: files-cross-workspace-localization-ignore"]
async fn cross_workspace_localization_publishes_private_temp_files_without_moving_the_source() {
    let source = Workspace::start(&[("a.ts", b"from a")]).await;
    let target = Workspace::start(&[("own.ts", b"own")]).await;
    let mut origin = source.connect("localize-source", 1).await;
    let mut destination = target.connect("localize-target", 2).await;
    let localized = timeout(Duration::from_secs(8), async {
        let captured = origin.capture_workspace_file(path("a.ts")).await.unwrap();
        destination
            .import_workspace_file(
                CreateEntryRequest {
                    parent: path(".cate/tmp"),
                    name: path("a.ts"),
                },
                captured,
                None,
            )
            .await
            .unwrap()
    })
    .await
    .expect("cross-workspace localization must finish");
    let target_root = target.config.runtime.workspace();
    let local_copy = fs::read(target_root.join(".cate/tmp/a.ts")).unwrap();
    let target_original = fs::read(target_root.join("own.ts")).unwrap();
    let source_original = fs::read(source.config.runtime.workspace().join("a.ts")).unwrap();
    let ignore = fs::read_to_string(target_root.join(".cate/.gitignore"));
    origin.stop();
    destination.stop();
    source.stop().await;
    target.stop().await;

    assert_eq!(localized, path(".cate/tmp/a.ts"));
    assert_eq!(local_copy, b"from a");
    assert_eq!(source_original, local_copy);
    assert_eq!(target_original, b"own");
    assert!(
        ignore
            .expect("the first localized reference must seed .cate/.gitignore")
            .lines()
            .any(|rule| rule == "*"),
        "localized references must stay out of version control",
    );
}

#[tokio::test]
async fn closing_worktree_panels_setting_writes_through_the_workspace_service() {
    use cate_protocol::runtime_rpc::{WorkspaceSettingChange, WorkspaceSettingsFeed};
    use serde_json::Value;

    async fn settings_reply(client: &mut LocalReconnectSession) -> WorkspaceSettingsFeed {
        timeout(Duration::from_secs(8), async {
            loop {
                client.step().await.unwrap();
                if let Some((reply, _)) = client.take_workspace_settings_reply() {
                    return reply.expect("workspace settings request must succeed");
                }
            }
        })
        .await
        .expect("workspace settings request must finish")
    }

    let workspace = Workspace::start(&[]).await;
    let mut client = workspace.connect("worktree-preference", 1).await;
    let name = "closeWorktreePanelsOnDelete";
    assert!(client.observe_workspace_settings(None));
    let WorkspaceSettingsFeed::Snapshot { values, .. } = settings_reply(&mut client).await else {
        panic!("initial settings read must return a snapshot");
    };
    assert_eq!(values[name], Value::Bool(true));

    assert!(client.set_workspace_setting(&WorkspaceSettingChange {
        key: name.into(),
        value: Value::Bool(false),
    }));
    let WorkspaceSettingsFeed::Change { patch, .. } = settings_reply(&mut client).await else {
        panic!("the setting edit must return a change");
    };
    assert_eq!(patch.len(), 1);
    assert_eq!(patch[name], Value::Bool(false));

    client.stop();
    let mut reopened = workspace.connect("worktree-preference", 1).await;
    assert!(reopened.observe_workspace_settings(None));
    let WorkspaceSettingsFeed::Snapshot { values, .. } = settings_reply(&mut reopened).await else {
        panic!("reopened settings must return a snapshot");
    };
    assert_eq!(values[name], Value::Bool(false));
    reopened.stop();
    workspace.stop().await;
}

#[tokio::test]
#[ignore = "gap: files-localization-worktree-temp-destination"]
async fn localized_reference_uses_the_selected_linked_worktree_temp_directory() {
    use cate_protocol::repository_rpc::{CreateWorktreeRequest, LinkedCheckout};
    use std::{os::unix::ffi::OsStringExt, path::PathBuf};

    let source = Workspace::start(&[("a.ts", b"from a")]).await;
    let target = Workspace::start(&[("src/seed.ts", b"seed")]).await;
    let root = target.config.runtime.workspace().to_owned();
    git(&root, &["init", "-b", "main"]);
    git(&root, &["add", "--", "src/seed.ts"]);
    git(
        &root,
        &["commit", "-m", "Seed fixture", "--", "src/seed.ts"],
    );
    let head = git(&root, &["rev-parse", "HEAD"]);
    let mut origin = source.connect("localized-source", 1).await;
    let mut destination = target.connect("localized-target", 2).await;
    let (result, worktree) = timeout(Duration::from_secs(10), async {
        let checkout = destination
            .repository_create_worktree(&CreateWorktreeRequest {
                name: "feature".into(),
                commit: head,
            })
            .await
            .expect("create the linked checkout through the trusted runtime");
        let LinkedCheckout::Ready {
            path: checkout_path,
        } = checkout.checkout
        else {
            panic!("the selected checkout must be ready");
        };
        let worktree = match checkout_path {
            FilePath::Utf8(path) => PathBuf::from(path),
            FilePath::UnixBytes(path) => std::ffi::OsString::from_vec(path).into(),
            _ => panic!("a Unix checkout must have a native path"),
        };
        assert_eq!(fs::read(worktree.join("src/seed.ts")).unwrap(), b"seed");
        let in_workspace = worktree
            .strip_prefix(&root)
            .expect("managed checkout inside workspace");
        let parent = in_workspace.join(".cate/tmp");
        let bytes = origin.capture_workspace_file(path("a.ts")).await.unwrap();
        let reply = destination
            .import_workspace_file(
                CreateEntryRequest {
                    parent: path(parent.to_str().unwrap()),
                    name: path("a.ts"),
                },
                bytes,
                None,
            )
            .await;
        (reply, worktree)
    })
    .await
    .expect("localization near a ready worktree must finish");
    let copy = fs::read(worktree.join(".cate/tmp/a.ts"));
    let wrote_primary = root.join(".cate/tmp/a.ts").exists();
    origin.stop();
    destination.stop();
    source.stop().await;
    target.stop().await;

    assert!(
        !wrote_primary,
        "the selected destination is inside the linked worktree"
    );
    assert_eq!(
        result.expect("localization must create temp storage in the selected linked checkout"),
        path(".cate/worktrees/feature/.cate/tmp/a.ts"),
    );
    assert_eq!(copy.unwrap(), b"from a");
}
