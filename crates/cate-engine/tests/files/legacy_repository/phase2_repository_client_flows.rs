use super::*;
use cate_model::{
    Batch, ClientId, Operation, Panel, PanelId, PanelKind, PlacementTarget, TextEdit, WorktreeId,
};
use cate_protocol::{DocumentMutation, OperationKey, file_rpc::text};

async fn apply_panel_change(fixture: &mut RepositoryFixture, operation: Operation, counter: u64) {
    let before = fixture.snapshot().await;
    let request = DocumentMutation {
        epoch: before.epoch,
        base_sequence: before.sequence,
        key: OperationKey {
            client: ClientId::new("worktree-panel-close").unwrap(),
            counter,
        },
        batch: Batch {
            operations: vec![operation],
            discard: Default::default(),
        },
    };
    let reply = output::<document::Apply>(fixture.peer.call::<document::Apply>(&request).await);
    let DocumentRpcResult::Value(receipt) = reply else {
        panic!("panel document edit {counter} rejected: {reply:?}");
    };
    assert_eq!(receipt.sequence, before.sequence + 1);
}

async fn adopt(
    fixture: &mut RepositoryFixture,
    name: &str,
) -> (WorktreeId, repo::WorktreeRepositorySelection) {
    let path = fixture.root().join(name);
    git(
        fixture.root(),
        &["worktree", "add", "-b", name, path.to_str().unwrap()],
    );
    fs::write(path.join("note.txt"), b"original\n").unwrap();
    let registration = FilePath::Utf8(name.into());
    let inventory = output::<repo::Worktrees>(fixture.peer.call::<repo::Worktrees>(&()).await);
    let linked = inventory
        .linked
        .into_iter()
        .find(|row| row.registration == registration)
        .unwrap();
    let request = repo::AdoptWorktreeRequest {
        registration,
        observation: linked.observation.unwrap(),
    };
    let adopted =
        output::<repo::AdoptWorktree>(fixture.peer.call::<repo::AdoptWorktree>(&request).await);
    let snapshot = fixture.snapshot().await;
    let id = snapshot
        .document
        .worktrees
        .into_iter()
        .find_map(|(id, worktree)| (Path::new(&worktree.path) == path).then_some(id))
        .unwrap();
    (
        id,
        repo::WorktreeRepositorySelection {
            registration: adopted.registration,
            observation: adopted.observation.unwrap(),
        },
    )
}

#[test]
fn opening_the_same_filename_in_a_linked_checkout_preserves_the_dirty_primary_buffer() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let (_, selected) = adopt(&mut fixture, "editor-switch").await;
        let root_file = fixture.root().join("note.txt");
        let linked_file = fixture.root().join("editor-switch/note.txt");
        fs::write(&root_file, b"primary").unwrap();
        fs::write(&linked_file, b"linked").unwrap();
        let name = FilePath::Utf8("note.txt".into());
        let root = output::<rpc::OpenText>(
            fixture
                .peer
                .call::<rpc::OpenText>(&text::Open { path: name.clone() })
                .await,
        );
        let dirty = output::<rpc::EditText>(
            fixture
                .peer
                .call::<rpc::EditText>(&text::Edit {
                    buffer: root.buffer,
                    edit: TextEdit {
                        expected: root.version,
                        start: 0,
                        delete_bytes: 0,
                        insert: "unsaved ".into(),
                    },
                })
                .await,
        )
        .head;
        assert!(dirty.dirty);

        let other = output::<rpc::OpenWorktreeText>(
            fixture
                .peer
                .call::<rpc::OpenWorktreeText>(&text::OpenWorktree {
                    checkout: selected,
                    path: name.clone(),
                })
                .await,
        );
        assert_eq!(other.path, FilePath::Utf8("editor-switch/note.txt".into()));
        assert_ne!(other.head.buffer, dirty.buffer);
        assert!(!other.head.dirty);
        let reopened = output::<rpc::OpenText>(
            fixture
                .peer
                .call::<rpc::OpenText>(&text::Open { path: name })
                .await,
        );
        assert_eq!(reopened, dirty);
        assert_eq!(fs::read(root_file).unwrap(), b"primary");
        assert_eq!(fs::read(linked_file).unwrap(), b"linked");
        fixture.stop().await;
    });
}

#[test]
fn an_orphan_with_a_bound_dirty_editor_is_refused_until_the_binding_closes() {
    run(async {
        let (files, config) = config();
        init_git(config.runtime.workspace());
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        drop(trust);
        let (stop, task) = serve(runtime);
        let peer = Peer::open(&config, Some(99), false).await;
        let mut fixture = RepositoryFixture {
            files,
            config,
            stop,
            task,
            peer,
        };
        let (first, _) = adopt(&mut fixture, "orphan-one").await;
        let (second, selection) = adopt(&mut fixture, "orphan-two").await;
        let opened = output::<rpc::OpenWorktreeText>(
            fixture
                .peer
                .call::<rpc::OpenWorktreeText>(&text::OpenWorktree {
                    checkout: selection.clone(),
                    path: FilePath::Utf8("note.txt".into()),
                })
                .await,
        );
        let buffer = text::Buffer {
            buffer: opened.head.buffer,
        };
        let dirty = output::<rpc::EditText>(
            fixture
                .peer
                .call::<rpc::EditText>(&text::Edit {
                    buffer: buffer.buffer,
                    edit: TextEdit {
                        expected: opened.head.version,
                        start: 0,
                        delete_bytes: 0,
                        insert: "unsaved ".into(),
                    },
                })
                .await,
        )
        .head;
        assert!(dirty.dirty);

        let pane = PanelId::new("dirty-orphan-editor").unwrap();
        apply_panel_change(
            &mut fixture,
            Operation::CreatePanel {
                id: pane.clone(),
                panel: Panel {
                    kind: PanelKind::Editor,
                    title: "Orphan editor".into(),
                    fields: [(
                        "filePath".into(),
                        serde_json::to_value(opened.path).unwrap(),
                    )]
                    .into(),
                    canvas: None,
                    worktree: Some(second.clone()),
                },
                target: PlacementTarget::Window {
                    window: cate_model::WindowId::main(),
                    stack: cate_model::DockId::new("main").unwrap(),
                },
            },
            1,
        )
        .await;

        for name in ["orphan-one", "orphan-two"] {
            fs::rename(
                fixture.root().join(".git/worktrees").join(name),
                fixture.files.root().join(format!("{name}-registration")),
            )
            .unwrap();
        }
        let inventory = output::<repo::Worktrees>(fixture.peer.call::<repo::Worktrees>(&()).await);
        let stale = |name| {
            inventory
                .records
                .iter()
                .find_map(|row| match row {
                    repo::WorktreeRecord::StaleAdoption {
                        registration: FilePath::Utf8(registration),
                        observation,
                    } if registration == name => Some(repo::ForgetWorktreeRequest {
                        registration: FilePath::Utf8(registration.clone()),
                        observation: observation.clone(),
                    }),
                    _ => None,
                })
                .expect("orphaned adoption must be visible to the native owner")
        };
        let refuses = stale("orphan-two");
        let DocumentRpcResult::Value(durable) =
            output::<document::Flush>(fixture.peer.call::<document::Flush>(&()).await)
        else {
            panic!("bound Editor was not durable");
        };
        let before = fixture.snapshot().await;
        assert_eq!(before.sequence, durable);
        let reply = fixture.peer.call::<repo::ForgetWorktree>(&refuses).await;
        assert!(matches!(reply, Reply::Error(error)
            if error.code == RpcErrorCode::Conflict && error.message == "Git worktree still has bound panels"));
        assert_eq!(fixture.snapshot().await, before);
        assert_eq!(
            output::<rpc::TextHead>(fixture.peer.call::<rpc::TextHead>(&buffer).await),
            dirty
        );

        // Independent retirement can go ahead despite another orphan's refusal.
        let allowed = stale("orphan-one");
        output::<repo::ForgetWorktree>(fixture.peer.call::<repo::ForgetWorktree>(&allowed).await);
        let remaining = fixture.snapshot().await;
        assert!(!remaining.document.worktrees.contains_key(&first));
        assert!(remaining.document.worktrees.contains_key(&second));
        assert_eq!(
            remaining.document.panels[&pane].worktree.as_ref(),
            Some(&second)
        );

        let refusal = fixture
            .peer
            .call::<rpc::CloseText>(&text::Close {
                buffer: buffer.buffer,
                expected: dirty.version.clone(),
            })
            .await;
        rejected(refusal, RpcErrorCode::Conflict);
        let cleaned = output::<rpc::EditText>(
            fixture
                .peer
                .call::<rpc::EditText>(&text::Edit {
                    buffer: buffer.buffer,
                    edit: TextEdit {
                        expected: dirty.version,
                        start: 0,
                        delete_bytes: "unsaved ".len() as u32,
                        insert: String::new(),
                    },
                })
                .await,
        )
        .head;
        assert!(!cleaned.dirty);
        assert!(output::<rpc::CloseText>(
            fixture
                .peer
                .call::<rpc::CloseText>(&text::Close {
                    buffer: buffer.buffer,
                    expected: cleaned.version,
                })
                .await
        ));
        apply_panel_change(&mut fixture, Operation::RemovePanel { id: pane }, 2).await;
        output::<repo::ForgetWorktree>(fixture.peer.call::<repo::ForgetWorktree>(&refuses).await);
        let retired = fixture.snapshot().await;
        assert!(retired.document.worktrees.is_empty());
        for name in ["orphan-one", "orphan-two"] {
            assert_eq!(
                fs::read(fixture.root().join(name).join("note.txt")).unwrap(),
                b"original\n"
            );
        }
        fixture.stop().await;
    });
}
