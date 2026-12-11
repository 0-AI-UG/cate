use cate_client::{DocumentProjection, LayoutHistoryDirection, ProjectionError};
use cate_model::{
    Batch, ClientId, DockId, Document, EpochId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, WindowId,
};
use cate_protocol::{DocumentEvent, DocumentSnapshot, OperationKey};

fn client() -> DocumentProjection {
    DocumentProjection::new(
        ClientId::new("local").unwrap(),
        DocumentSnapshot {
            epoch: EpochId::new("fixture").unwrap(),
            sequence: 0,
            durable_through: 0,
            document: Document::default(),
            client_counters: Default::default(),
            retired_counters: 0,
            editor_reveals: Default::default(),
            warnings: vec![],
            persistence_problem: None,
        },
    )
    .unwrap()
}

fn batch(operations: Vec<Operation>) -> Batch {
    Batch {
        operations,
        discard: Default::default(),
    }
}

fn id(name: &str) -> PanelId {
    PanelId::new(name).unwrap()
}

fn create(name: &str, target: PlacementTarget) -> Operation {
    Operation::CreatePanel {
        id: id(name),
        panel: Panel {
            title: name.into(),
            kind: PanelKind::Surface,
            canvas: None,
            worktree: None,
            fields: Default::default(),
        },
        target,
    }
}

fn rename(name: &str, title: &str) -> Operation {
    Operation::SetTitle {
        id: id(name),
        title: title.into(),
    }
}

fn apply(client: &mut DocumentProjection, key: OperationKey, batch: Batch) {
    let epoch = client.confirmed().epoch.clone();
    let sequence = client.confirmed().sequence + 1;
    client
        .apply_event(DocumentEvent::Applied {
            epoch: epoch.clone(),
            sequence,
            key,
            batch,
        })
        .unwrap();
    client
        .apply_event(DocumentEvent::Durable {
            epoch,
            through: sequence,
        })
        .unwrap();
}

fn peer(client: &mut DocumentProjection, counter: u64, operations: Vec<Operation>) {
    apply(
        client,
        OperationKey {
            client: ClientId::new("peer").unwrap(),
            counter,
        },
        batch(operations),
    );
}

fn local(client: &mut DocumentProjection) {
    let edit = client.next_request().unwrap().unwrap();
    apply(client, edit.key, edit.batch);
}

#[test]
fn a_peers_confirmed_panel_creation_leaves_local_undo_empty() {
    let mut client = client();
    peer(
        &mut client,
        1,
        vec![create(
            "peer-panel",
            PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("main").unwrap(),
            },
        )],
    );
    assert!(client.visible().panels.contains_key(&id("peer-panel")));
    assert_eq!(
        client.submit_layout_history(LayoutHistoryDirection::Undo),
        Err(ProjectionError::NoHistory)
    );
    assert!(client.next_request().unwrap().is_none());
    assert_eq!(client.visible(), &client.confirmed().document);
    assert_eq!(client.confirmed().sequence, 1);
}

#[test]
fn grouped_title_undo_restores_the_untouched_title_and_keeps_a_peers_replacement() {
    let mut client = client();
    let stack = DockId::new("main").unwrap();
    peer(
        &mut client,
        1,
        vec![
            create(
                "first",
                PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: stack.clone(),
                },
            ),
            create("second", PlacementTarget::Tab { stack, index: 1 }),
        ],
    );
    client
        .submit(batch(vec![
            rename("first", "local first"),
            rename("second", "local second"),
        ]))
        .unwrap();
    local(&mut client);
    peer(&mut client, 2, vec![rename("first", "from peer")]);

    client
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    local(&mut client);
    assert_eq!(
        client.confirmed().document.panels[&id("first")].title,
        "from peer"
    );
    assert_eq!(
        client.confirmed().document.panels[&id("second")].title,
        "second"
    );
    assert_eq!(client.visible(), &client.confirmed().document);
    assert!(client.pending().next().is_none());
}
