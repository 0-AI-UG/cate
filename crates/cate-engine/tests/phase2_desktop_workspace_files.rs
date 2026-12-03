#![cfg(unix)]

use cate_client::{DocumentConnectionState, TrustState};
use cate_desktop::{
    DocumentTransportProgress, LocalDocumentSession, LocalReconnectProgress, LocalReconnectSession,
};
use cate_engine::{EngineConfig, PanelDocumentGuard};
use cate_model::ClientId;
use cate_protocol::{
    ClientDeclaration,
    file_rpc::{
        FilePath,
        search::{Search, SearchMode},
    },
};
use cate_test_support::TestRun;
use std::{fs, path::Path, sync::Arc, time::Duration};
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
                || client.session().trust().unwrap().state() != TrustState::AwaitingDecision
            {
                client.step().await.unwrap();
            }
            client.decide_trust(true).unwrap();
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

#[tokio::test]
#[ignore = "gap: files-search-independent-scopes"]
async fn two_scoped_searches_keep_independent_streams_on_one_workspace() {
    let workspace = Workspace::start(&[
        ("checkout-a/first.txt", b"needle"),
        ("checkout-b/second.txt", b"other"),
    ])
    .await;
    let mut client = workspace.connect("two-search-scopes", 1).await;
    let search = |scope: &str, query: &str| Search {
        query: query.into(),
        mode: SearchMode::Content,
        case_sensitive: true,
        max_matches: 8,
        scope: Some(path(scope)),
        excludes: Vec::new(),
        respect_ignore: true,
    };
    let first = client
        .start_workspace_search(search("checkout-a", "needle"))
        .unwrap();
    timeout(Duration::from_secs(3), async {
        while client.step().await.unwrap()
            != LocalReconnectProgress::Document(DocumentTransportProgress::WorkspaceSearchReceived)
        {
        }
    })
    .await
    .expect("the first scope must reach the runtime before the second starts");
    assert!(
        client.take_workspace_search_update().is_none(),
        "the first stream must be admitted and waiting for result rows",
    );

    let second = client
        .start_workspace_search(search("checkout-b", "other"))
        .unwrap();
    let mut first_rows = Vec::new();
    let mut second_rows = Vec::new();
    let mut first_done = false;
    let mut second_done = false;
    let received = timeout(Duration::from_secs(3), async {
        while !(first_done && second_done) {
            client.step().await.unwrap();
            if let Some(update) = client.take_workspace_search_update() {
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
