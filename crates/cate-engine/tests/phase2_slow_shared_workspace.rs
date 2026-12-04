#![cfg(unix)]

use cate_client::{LayoutHistoryDirection, LocalEditId, ReconnectState};
use cate_desktop::{LocalDocumentSession, LocalReconnectProgress, LocalReconnectSession};
use cate_engine::EngineConfig;
use cate_model::{
    Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{ClientDeclaration, DocumentSnapshot};
use cate_test_support::TestRun;
use cate_transport::{LocalListener, connect_local};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::oneshot,
    task::JoinSet,
    time::{sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(22);

#[path = "phase2_slow_shared_workspace/shared_document.rs"]
mod shared_document;

#[path = "phase2_slow_shared_workspace/shared_editor.rs"]
mod shared_editor;

#[path = "phase2_slow_shared_workspace/shared_session.rs"]
mod shared_session;

async fn forward_with_latency(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let mut buffer = [0; 4096];
    let mut chunk = 0;
    loop {
        let count = from.read(&mut buffer).await?;
        if count == 0 {
            return Ok(());
        }
        sleep(Duration::from_millis(80 + 10 * (chunk % 5))).await;
        to.write_all(&buffer[..count]).await?;
        chunk += 1;
    }
}

fn lagged_socket(path: &Path, runtime: PathBuf, tasks: &mut JoinSet<()>) {
    let listener = LocalListener::bind(path).unwrap();
    tasks.spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                connection = listener.accept() => {
                    let (client_read, client_write) = connection.unwrap().into_split();
                    let (runtime_read, runtime_write) = connect_local(&runtime).await.unwrap().into_split();
                    connections.spawn(async move {
                        tokio::select! {
                            _ = forward_with_latency(client_read, runtime_write) => {}
                            _ = forward_with_latency(runtime_read, client_write) => {}
                        }
                    });
                }
                finished = connections.join_next(), if !connections.is_empty() => {
                    finished.unwrap().unwrap();
                }
            }
        }
    });
}

fn desktop(name: &str, key: u8, path: PathBuf) -> LocalReconnectSession {
    LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new(name).unwrap()),
        path,
        ClientDeclaration {
            public_key: vec![key],
            name: name.into(),
            features: vec!["canvas".into()],
        },
    )
}

async fn settled(client: &mut LocalReconnectSession, sequence: u64) -> DocumentSnapshot {
    timeout(WAIT, async {
        loop {
            let core = client.session().core();
            assert!(core.issue().is_none(), "{:?}", core.issue());
            if matches!(client.state(), ReconnectState::Live { .. })
                && let Some(projection) = core.projection()
                && projection.confirmed().sequence == sequence
                && projection.pending().next().is_none()
            {
                return projection.confirmed().clone();
            }
            client.step().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the delayed client did not settle on sequence {sequence}"))
}

fn submit(client: &mut LocalReconnectSession, operation: Operation) -> LocalEditId {
    client
        .submit(Batch {
            operations: vec![operation],
            discard: Default::default(),
        })
        .unwrap()
}

fn terminal_at(id: &PanelId, target: PlacementTarget) -> Operation {
    Operation::CreatePanel {
        id: id.clone(),
        panel: Panel {
            kind: PanelKind::Terminal,
            title: "Initial title".into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        },
        target,
    }
}

#[tokio::test]
async fn delayed_desktop_undo_reverts_its_own_title_without_reverting_the_peer() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("project");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let runtime = config.start_local_terminals().await.unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let upstream = config.runtime.socket();
    let path = fixture.root().join("slow.sock");
    let mut connections = JoinSet::new();
    lagged_socket(&path, upstream.clone(), &mut connections);
    let mut owner = desktop("fast", 60, upstream);
    let mut delayed = desktop("delayed", 61, path);
    tokio::join!(settled(&mut owner, 0), settled(&mut delayed, 0));

    let mine = PanelId::new("renamed-by-delayed").unwrap();
    let theirs = PanelId::new("renamed-by-fast").unwrap();
    let stack = DockId::new("undo-fixture-dock").unwrap();
    submit(
        &mut owner,
        terminal_at(
            &mine,
            PlacementTarget::Window {
                window: WindowId::main(),
                stack: stack.clone(),
            },
        ),
    );
    settled(&mut owner, 1).await;
    submit(
        &mut owner,
        terminal_at(&theirs, PlacementTarget::Tab { stack, index: 1 }),
    );
    tokio::join!(settled(&mut owner, 2), settled(&mut delayed, 2));
    submit(
        &mut delayed,
        Operation::SetTitle {
            id: mine.clone(),
            title: "By delayed client".into(),
        },
    );
    tokio::join!(settled(&mut owner, 3), settled(&mut delayed, 3));
    submit(
        &mut owner,
        Operation::SetTitle {
            id: theirs.clone(),
            title: "By fast client".into(),
        },
    );
    let (_, before_undo) = tokio::join!(settled(&mut owner, 4), settled(&mut delayed, 4));
    assert_eq!(
        before_undo.document.panels[&mine].title,
        "By delayed client"
    );
    assert_eq!(before_undo.document.panels[&theirs].title, "By fast client");
    delayed
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    let (local, remote) = tokio::join!(settled(&mut owner, 5), settled(&mut delayed, 5));
    assert_eq!(local.document, remote.document);
    assert_eq!(remote.document.panels[&mine].title, "Initial title");
    assert_eq!(remote.document.panels[&theirs].title, "By fast client");
    drop((owner, delayed));
    connections.shutdown().await;
    stop.send(()).unwrap();
    timeout(WAIT, serving).await.unwrap().unwrap().unwrap();
}

async fn concurrent_renames(delay_both: bool) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("project");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let runtime = config.start_local_terminals().await.unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let upstream = config.runtime.socket();
    let mut proxies = JoinSet::new();
    let b_path = fixture.root().join("b.sock");
    lagged_socket(&b_path, upstream.clone(), &mut proxies);
    let a_path = if delay_both {
        let path = fixture.root().join("a.sock");
        lagged_socket(&path, upstream, &mut proxies);
        path
    } else {
        upstream
    };
    let mut a = desktop("slow-link-a", 51, a_path);
    let mut b = desktop("slow-link-b", 52, b_path);
    tokio::join!(settled(&mut a, 0), settled(&mut b, 0));
    let id = PanelId::new("renamed-terminal").unwrap();
    submit(
        &mut a,
        terminal_at(
            &id,
            PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("slow-fixture-dock").unwrap(),
            },
        ),
    );
    tokio::join!(settled(&mut a, 1), settled(&mut b, 1));

    for (client, prefix) in [(&mut a, "a"), (&mut b, "b")] {
        for index in 0..15 {
            submit(
                client,
                Operation::SetTitle {
                    id: id.clone(),
                    title: format!("{prefix}{index}"),
                },
            );
        }
    }
    let (a_snapshot, b_snapshot) = tokio::join!(settled(&mut a, 31), settled(&mut b, 31));
    assert_eq!(a_snapshot.epoch, b_snapshot.epoch);
    assert_eq!(a_snapshot.document, b_snapshot.document);
    assert!(matches!(
        a_snapshot.document.panels[&id].title.as_str(),
        "a14" | "b14"
    ));
    drop((a, b));
    proxies.shutdown().await;
    stop.send(()).unwrap();
    timeout(WAIT, serving).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
#[ignore = "gap: slow-shared-renames-refuse-stale-base"]
async fn concurrent_renames_converge_when_one_unix_socket_is_delayed() {
    concurrent_renames(false).await;
}

#[tokio::test]
#[ignore = "gap: slow-shared-renames-refuse-stale-base"]
async fn concurrent_renames_converge_when_both_unix_sockets_are_delayed() {
    concurrent_renames(true).await;
}

#[tokio::test]
#[ignore = "gap: delayed-reconnect-keeps-stale-rename-residue"]
async fn a_delayed_client_replays_the_valid_offline_rename_and_drops_the_removed_target() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("project");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let runtime = config.start_local_terminals().await.unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let upstream = config.runtime.socket();
    let path = fixture.root().join("slow.sock");
    let mut connections = JoinSet::new();
    lagged_socket(&path, upstream.clone(), &mut connections);
    let mut owner = desktop("fast", 60, upstream.clone());
    let mut delayed = desktop("delayed", 61, path.clone());
    tokio::join!(settled(&mut owner, 0), settled(&mut delayed, 0));

    let kept = PanelId::new("kept-terminal").unwrap();
    let removed = PanelId::new("removed-terminal").unwrap();
    let stack = DockId::new("offline-fixture-dock").unwrap();
    submit(
        &mut owner,
        terminal_at(
            &kept,
            PlacementTarget::Window {
                window: WindowId::main(),
                stack: stack.clone(),
            },
        ),
    );
    settled(&mut owner, 1).await;
    submit(
        &mut owner,
        terminal_at(&removed, PlacementTarget::Tab { stack, index: 1 }),
    );
    let (before, _) = tokio::join!(settled(&mut delayed, 2), settled(&mut owner, 2));
    assert!(before.document.panels.contains_key(&removed));

    connections.shutdown().await;
    timeout(WAIT, async {
        while delayed.step().await.unwrap() != LocalReconnectProgress::ConnectionFailed {}
    })
    .await
    .expect("the delayed socket closure did not reach the workspace client");
    assert!(matches!(delayed.state(), ReconnectState::Waiting { .. }));
    submit(
        &mut owner,
        Operation::RemovePanel {
            id: removed.clone(),
        },
    );
    settled(&mut owner, 3).await;
    submit(
        &mut delayed,
        Operation::SetTitle {
            id: kept.clone(),
            title: "Queued while offline".into(),
        },
    );
    let stale = submit(
        &mut delayed,
        Operation::SetTitle {
            id: removed.clone(),
            title: "Stale target".into(),
        },
    );
    assert_eq!(
        delayed
            .session()
            .core()
            .projection()
            .unwrap()
            .pending()
            .count(),
        2
    );

    lagged_socket(&path, upstream, &mut connections);
    delayed.retry().unwrap();
    let recovered = timeout(WAIT, async {
        loop {
            let core = delayed.session().core();
            if matches!(delayed.state(), ReconnectState::Live { .. })
                && let Some(projection) = core.projection()
                && projection.confirmed().sequence >= 3
                && projection.pending().next().is_none()
            {
                return projection.confirmed().clone();
            }
            delayed.step().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| {
        let core = delayed.session().core();
        let projection = core.projection().unwrap();
        let document = &projection.confirmed().document;
        assert_eq!(document.panels[&kept].title, "Queued while offline");
        assert!(!document.panels.contains_key(&removed));
        let pending: Vec<_> = projection.pending().collect();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, stale);
        panic!(
            "the valid rename committed but the stale rename stayed pending after reconnect, state {:?}, sequence {}, edit {:?}",
            delayed.state(),
            projection.confirmed().sequence,
            pending[0]
        );
    });
    let observed = settled(&mut owner, recovered.sequence).await;
    assert_eq!(recovered.epoch, before.epoch);
    assert_eq!(recovered.document, observed.document);
    assert!(!observed.document.panels.contains_key(&removed));
    assert_eq!(
        observed.document.panels[&kept].title,
        "Queued while offline"
    );
    drop((owner, delayed));
    connections.shutdown().await;
    stop.send(()).unwrap();
    timeout(WAIT, serving).await.unwrap().unwrap().unwrap();
}
