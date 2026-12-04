#[path = "shared_browser.rs"]
mod shared_browser;
#[path = "shared_document_store.rs"]
mod shared_document_store;

use super::*;
use cate_client::DocumentConnectionIssue;
use cate_model::EpochId;
use cate_protocol::DocumentCommandError;
use tokio::task::JoinHandle;

struct Serving {
    owner: cate_engine::DocumentHandle,
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<io::Result<()>>,
}

impl Serving {
    async fn start(config: &EngineConfig) -> Self {
        let runtime = config.start_local_terminals().await.unwrap();
        let owner = runtime.document_handle().clone();
        let (shutdown, stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .map(|_| ())
        });
        Self {
            owner,
            shutdown,
            task,
        }
    }

    async fn finish(self) {
        self.shutdown.send(()).unwrap();
        timeout(WAIT, self.task).await.unwrap().unwrap().unwrap();
    }
}

struct Workspace {
    _fixture: TestRun,
    config: EngineConfig,
    running: Serving,
    a: LocalReconnectSession,
    b: LocalReconnectSession,
}

impl Workspace {
    async fn start() -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let folder = fixture.root().join("project");
        fs::create_dir(&folder).unwrap();
        let config = EngineConfig::new(&folder, &fixture.root().join("d")).unwrap();
        let running = Serving::start(&config).await;
        let mut a = desktop("document-a", 81, config.runtime.socket());
        let mut b = desktop("document-b", 82, config.runtime.socket());
        tokio::join!(settled(&mut a, 0), settled(&mut b, 0));
        Self {
            _fixture: fixture,
            config,
            running,
            a,
            b,
        }
    }

    async fn create(&mut self, names: &[&str]) -> Vec<PanelId> {
        let stack = DockId::new("shared-document").unwrap();
        let ids = names
            .iter()
            .map(|name| PanelId::new(*name).unwrap())
            .collect::<Vec<_>>();
        let operations = ids
            .iter()
            .enumerate()
            .map(|(index, id)| {
                terminal_at(
                    id,
                    if index == 0 {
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
                )
            })
            .collect();
        self.a
            .submit(Batch {
                operations,
                discard: Default::default(),
            })
            .unwrap();
        self.converge(1).await;
        ids
    }

    async fn converge(&mut self, sequence: u64) -> DocumentSnapshot {
        let (a, b) = tokio::join!(
            synchronized(&mut self.a, sequence),
            synchronized(&mut self.b, sequence)
        );
        let owner = self.running.owner.snapshot().await.unwrap();
        assert_eq!(a, b);
        assert_eq!(a, *owner);
        a
    }

    async fn finish(self) {
        drop((self.a, self.b));
        self.running.finish().await;
    }
}

fn rename(id: &PanelId, title: impl Into<String>) -> Operation {
    Operation::SetTitle {
        id: id.clone(),
        title: title.into(),
    }
}

fn projection(session: &LocalReconnectSession) -> &cate_client::DocumentProjection {
    session.session().core().projection().unwrap()
}

async fn synchronized(session: &mut LocalReconnectSession, sequence: u64) -> DocumentSnapshot {
    timeout(WAIT, async {
        loop {
            let core = session.session().core();
            assert!(
                matches!(
                    core.issue(),
                    None | Some(DocumentConnectionIssue::Domain(
                        DocumentCommandError::StaleBase { .. }
                    ))
                ),
                "unexpected native document issue: {:?}",
                core.issue()
            );
            if matches!(session.state(), ReconnectState::Live { .. })
                && let Some(view) = core.projection()
                && view.confirmed().sequence == sequence
                && view.confirmed().durable_through == sequence
                && view.pending().next().is_none()
            {
                return view.confirmed().clone();
            }
            session.step().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| {
        let view = projection(session);
        panic!(
            "document did not converge at {sequence}. Confirmed {}, pending {}, issue {:?}",
            view.confirmed().sequence,
            view.pending().count(),
            session.session().core().issue()
        )
    })
}

#[tokio::test]
async fn forty_concurrent_native_renames_converge_and_empty_both_journals() {
    let mut workspace = Workspace::start().await;
    let [panel] = workspace.create(&["rename-race"]).await.try_into().unwrap();
    for index in 0..20 {
        submit(&mut workspace.a, rename(&panel, format!("a{index}")));
        submit(&mut workspace.b, rename(&panel, format!("b{index}")));
    }
    assert_eq!(projection(&workspace.a).pending().count(), 20);
    assert_eq!(projection(&workspace.b).pending().count(), 20);
    let final_document = workspace.converge(41).await;
    assert!(matches!(
        final_document.document.panels[&panel].title.as_str(),
        "a19" | "b19"
    ));
    assert_eq!(
        final_document.client_counters[workspace.a.session().core().client()],
        21
    );
    assert_eq!(
        final_document.client_counters[workspace.b.session().core().client()],
        20
    );
    workspace.finish().await;
}

#[tokio::test]
async fn an_offline_client_replays_its_valid_title_and_catches_up_to_a_peer_add_and_remove() {
    let mut workspace = Workspace::start().await;
    let [kept, removed] = workspace
        .create(&["kept", "removed"])
        .await
        .try_into()
        .unwrap();
    workspace.b.stop();
    assert!(matches!(workspace.b.state(), ReconnectState::Stopped));
    let added = PanelId::new("added-while-peer-offline").unwrap();
    let stack = DockId::new("shared-document").unwrap();
    submit(
        &mut workspace.a,
        terminal_at(&added, PlacementTarget::Tab { stack, index: 2 }),
    );
    submit(
        &mut workspace.a,
        Operation::RemovePanel {
            id: removed.clone(),
        },
    );
    let queued = submit(&mut workspace.b, rename(&kept, "renamed offline"));
    let offline = projection(&workspace.b);
    assert_eq!(offline.pending().next().unwrap().id, queued);
    assert_eq!(offline.visible().panels[&kept].title, "renamed offline");
    assert_eq!(
        offline.confirmed().document.panels[&kept].title,
        "Initial title"
    );
    let online = synchronized(&mut workspace.a, 3).await;
    assert!(!online.document.panels.contains_key(&removed));
    assert!(online.document.panels.contains_key(&added));

    workspace.b.retry().unwrap();
    let recovered = workspace.converge(4).await;
    assert!(recovered.document.panels.contains_key(&added));
    assert!(!recovered.document.panels.contains_key(&removed));
    assert_eq!(recovered.document.panels[&kept].title, "renamed offline");
    assert_eq!(
        recovered.client_counters[workspace.b.session().core().client()],
        1
    );
    workspace.finish().await;
}

#[tokio::test]
#[ignore = "gap: shared-document-offline-removed-target-residue"]
async fn a_removed_panel_leaves_one_refusal_and_no_queued_edit_after_reconnect() {
    let mut workspace = Workspace::start().await;
    let [panel] = workspace.create(&["removed"]).await.try_into().unwrap();
    workspace.b.stop();
    submit(
        &mut workspace.a,
        Operation::RemovePanel { id: panel.clone() },
    );
    let stale = submit(&mut workspace.b, rename(&panel, "too late"));
    assert_eq!(projection(&workspace.b).pending().next().unwrap().id, stale);
    let accepted = synchronized(&mut workspace.a, 2).await;
    assert!(!accepted.document.panels.contains_key(&panel));
    workspace.b.retry().unwrap();
    timeout(WAIT, async {
        loop {
            if matches!(workspace.b.state(), ReconnectState::Live { .. })
                && projection(&workspace.b).confirmed().sequence == 2
            {
                break;
            }
            workspace.b.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    let recovered = projection(&workspace.b);
    assert_eq!(recovered.confirmed(), &accepted);
    assert!(!recovered.visible().panels.contains_key(&panel));
    assert!(
        !accepted
            .client_counters
            .contains_key(workspace.b.session().core().client())
    );
    let remaining = recovered.pending().cloned().collect::<Vec<_>>();
    workspace.finish().await;
    assert!(
        remaining.is_empty(),
        "the offline edit for a deleted panel should be refused and taken out of its journal: {remaining:?}"
    );
}

async fn observe_disconnect(session: &mut LocalReconnectSession) {
    timeout(WAIT, async {
        while session.step().await.unwrap() != LocalReconnectProgress::ConnectionFailed {}
    })
    .await
    .expect("runtime socket closure must reach each native client");
}

#[tokio::test]
async fn restarting_one_runtime_reconnects_both_clients_to_its_durable_document() {
    let mut workspace = Workspace::start().await;
    let [panel] = workspace
        .create(&["surviving-terminal"])
        .await
        .try_into()
        .unwrap();
    submit(&mut workspace.b, rename(&panel, "survives"));
    let saved = workspace.converge(2).await;
    workspace.running.finish().await;
    tokio::join!(
        observe_disconnect(&mut workspace.a),
        observe_disconnect(&mut workspace.b)
    );

    workspace.running = Serving::start(&workspace.config).await;
    let epoch: EpochId = workspace
        .running
        .owner
        .snapshot()
        .await
        .unwrap()
        .epoch
        .clone();
    assert_ne!(epoch, saved.epoch);
    workspace.a.retry().unwrap();
    workspace.b.retry().unwrap();
    let reopened = workspace.converge(2).await;
    assert_eq!(reopened.epoch, epoch);
    assert_eq!(reopened.document, saved.document);
    assert_eq!(reopened.client_counters, saved.client_counters);
    submit(&mut workspace.a, rename(&panel, "after restart"));
    let changed = workspace.converge(3).await;
    assert_eq!(changed.document.panels[&panel].title, "after restart");
    workspace.finish().await;
}

#[tokio::test]
async fn reopening_the_same_client_in_one_launch_preserves_its_durable_operation_counter() {
    let mut workspace = Workspace::start().await;
    let [panel] = workspace
        .create(&["retained-terminal"])
        .await
        .try_into()
        .unwrap();
    for index in 0..5 {
        submit(&mut workspace.a, rename(&panel, format!("t{index}")));
    }
    let saved = workspace.converge(6).await;
    let identity = workspace.a.session().core().client().clone();
    assert_eq!(saved.client_counters[&identity], 6);
    workspace.a.stop();
    workspace.a = desktop("document-a", 81, workspace.config.runtime.socket());
    assert_eq!(workspace.a.session().core().client(), &identity);
    assert_eq!(workspace.converge(6).await, saved);

    submit(&mut workspace.a, rename(&panel, "sixth"));
    let exact = workspace.converge(7).await;
    assert!(workspace.a.session().core().issue().is_none());
    assert_eq!(exact.epoch, saved.epoch);
    assert_eq!(exact.document.panels[&panel].title, "sixth");
    assert_eq!(exact.client_counters[&identity], 7);
    workspace.finish().await;
}
