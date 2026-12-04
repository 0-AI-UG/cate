#![cfg(unix)]

use cate_client::DocumentConnectionState;
use cate_desktop::LocalDocumentSession;
use cate_engine::{DocumentGuard, EngineConfig};
use cate_model::{
    Batch, Change, ClientId, DockId, DocumentError, Operation, Panel, PanelId, PanelKind,
    Placement, PlacementTarget, WindowId,
};
use cate_protocol::{ClientDeclaration, DocumentMutation, DocumentSnapshot, OperationKey};
use cate_test_support::TestRun;
use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::oneshot, time::timeout};

#[derive(Default)]
struct CloseGuards(Mutex<Vec<BTreeSet<PanelId>>>);

impl DocumentGuard for CloseGuards {
    fn check(&self, change: Change<'_>) -> Result<(), DocumentError> {
        if !change.removed.is_empty() {
            self.0.lock().unwrap().push(change.removed.clone());
        }
        Ok(())
    }
}

fn isolated_paths() -> (TestRun, EngineConfig) {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let project = run.root().join("workspace");
    fs::create_dir(&project).unwrap();
    let config = EngineConfig::new(&project, &run.root().join("d")).unwrap();
    (run, config)
}

fn panel(id: &PanelId, kind: PanelKind, target: PlacementTarget) -> Operation {
    Operation::CreatePanel {
        id: id.clone(),
        panel: Panel {
            kind,
            title: id.as_str().into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        },
        target,
    }
}

fn window_target(window: &WindowId, stack: &DockId) -> PlacementTarget {
    PlacementTarget::Window {
        window: window.clone(),
        stack: stack.clone(),
    }
}

fn batch(operations: Vec<Operation>) -> Batch {
    Batch {
        operations,
        discard: Default::default(),
    }
}

async fn peer(config: &EngineConfig, name: &str, key: u8) -> LocalDocumentSession {
    let mut peer = LocalDocumentSession::new(ClientId::new(name).unwrap());
    peer.connect(
        &config.runtime.socket(),
        ClientDeclaration {
            public_key: vec![key],
            name: name.into(),
            features: vec![],
        },
    )
    .await
    .unwrap();
    peer
}

async fn await_revision(peer: &mut LocalDocumentSession, revision: u64) -> DocumentSnapshot {
    loop {
        if peer.core().state() == DocumentConnectionState::Live {
            let snapshot = peer.core().projection().unwrap().confirmed();
            if snapshot.sequence >= revision {
                return snapshot.clone();
            }
        }
        peer.step().await.unwrap();
    }
}

#[tokio::test]
async fn separate_desktop_clients_observe_durable_window_addition_and_close() {
    timeout(Duration::from_secs(10), async {
        let (_run, config) = isolated_paths();
        let runtime = config
            .start_local(Arc::new(CloseGuards::default()))
            .await
            .unwrap();
        let owner = runtime.document_handle().clone();
        let (stop, closed) = oneshot::channel();
        let server = tokio::spawn(runtime.serve(async {
            let _ = closed.await;
        }));
        let original = WindowId::new("W1").unwrap();
        let original_stack = DockId::new("first-detached-stack").unwrap();
        let main = WindowId::main();
        let original_panel = PanelId::new("d1").unwrap();
        let mut writer = peer(&config, "native-layout-author", 17).await;
        await_revision(&mut writer, 0).await;
        writer
            .submit(batch(vec![panel(
                &original_panel,
                PanelKind::Surface,
                window_target(&original, &original_stack),
            )]))
            .unwrap();
        await_revision(&mut writer, 1).await;

        let mut viewer = peer(&config, "native-layout-observer", 18).await;
        let initial = await_revision(&mut viewer, 1).await;
        assert_eq!(
            initial
                .document
                .windows
                .keys()
                .cloned()
                .collect::<BTreeSet<_>>(),
            [main, original].into()
        );
        let next = WindowId::new("W2").unwrap();
        let next_stack = DockId::new("new-detached-stack").unwrap();
        let next_panel = PanelId::new("d3").unwrap();
        writer
            .submit(batch(vec![panel(
                &next_panel,
                PanelKind::Surface,
                window_target(&next, &next_stack),
            )]))
            .unwrap();
        await_revision(&mut writer, 2).await;
        let opened = await_revision(&mut viewer, 2).await;
        assert_eq!(opened.document.windows.len(), 3);
        assert_eq!(
            opened.document.placements().unwrap()[&next_panel],
            Placement::Window {
                window: next.clone(),
                stack: next_stack,
                index: 0,
            }
        );
        assert_eq!(owner.flush().await.unwrap(), opened.sequence);
        let file = config.runtime.directory().join("document.json");
        let storage: serde_json::Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert_eq!(
            storage["document"]["windows"]["W2"],
            serde_json::json!({
                "dock": { "kind": "stack", "id": "new-detached-stack", "panels": ["d3"] }
            })
        );

        writer
            .submit(batch(vec![Operation::CloseWindow { window: next }]))
            .unwrap();
        await_revision(&mut writer, 3).await;
        let after = await_revision(&mut viewer, 3).await;
        assert_eq!(after.document, initial.document);
        assert_eq!(owner.flush().await.unwrap(), after.sequence);
        viewer.disconnect();
        writer.disconnect();
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
    })
    .await
    .expect("separate native clients did not observe the durable window transitions");
}

#[tokio::test]
#[ignore = "gap: detached-window-recoverable-close-rejects-editor-before-guards"]
async fn the_native_recoverable_close_checks_both_panels_before_committing() {
    timeout(Duration::from_secs(10), async {
        let (_run, config) = isolated_paths();
        let guards = Arc::new(CloseGuards::default());
        let runtime = config.start_local(guards.clone()).await.unwrap();
        let owner = runtime.document_handle();
        let original = owner.snapshot().await.unwrap();
        let client = ClientId::new("confirmed-native-close").unwrap();
        let mutation = |snapshot: &DocumentSnapshot, counter, operations| DocumentMutation {
            epoch: snapshot.epoch.clone(),
            base_sequence: snapshot.sequence,
            key: OperationKey { client: client.clone(), counter },
            batch: batch(operations),
        };
        let window = WindowId::new("W1").unwrap();
        let stack = DockId::new("detached-stack").unwrap();
        let editor = PanelId::new("editor").unwrap();
        let sibling = PanelId::new("sibling").unwrap();
        owner.apply(mutation(&original, 1, vec![
            panel(&editor, PanelKind::Editor, window_target(&window, &stack)),
            panel(&sibling, PanelKind::Surface, PlacementTarget::Tab { stack, index: 1 }),
        ])).await.unwrap();
        let before = owner.snapshot().await.unwrap();
        assert_eq!(before.document.windows.len(), 2);

        // This is the operation emitted by the native detached window's Close action.
        let result = owner.apply(mutation(&before, 2, vec![
            Operation::CloseRecoverableWindow { window: window.clone() },
        ])).await;
        let after = owner.snapshot().await.unwrap();
        let checked = guards.0.lock().unwrap().clone();
        runtime.serve(async {}).await.unwrap();
        assert!(result.is_ok(),
            "confirmed native Close should admit both panels to the guard before commit. Result: {result:?}, guard calls: {checked:?}, unchanged document: {}",
            after.document == before.document
        );
        assert_eq!(checked, [BTreeSet::from([editor.clone(), sibling.clone()])]);
        assert!(!after.document.windows.contains_key(&window));
        assert!(!after.document.panels.contains_key(&editor));
        assert!(!after.document.panels.contains_key(&sibling));
        assert!(after.document.windows.contains_key(&WindowId::main()));
    }).await.expect("the native detached close did not finish in the isolated document owner");
}
