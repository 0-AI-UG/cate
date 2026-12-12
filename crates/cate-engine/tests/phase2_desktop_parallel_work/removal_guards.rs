use super::*;
use cate_model::{Batch, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId};
use cate_protocol::DocumentSnapshot;
use std::{io::ErrorKind, os::unix::fs::PermissionsExt};

fn confirmed(repo: &Repository) -> &DocumentSnapshot {
    repo.client
        .session()
        .core()
        .projection()
        .unwrap()
        .confirmed()
}

async fn submit(repo: &mut Repository, operation: Operation) {
    let before = confirmed(repo).sequence;
    repo.client
        .submit(Batch {
            operations: vec![operation],
            discard: Default::default(),
        })
        .unwrap();
    timeout(Duration::from_secs(8), async {
        while confirmed(repo).sequence == before {
            repo.client.step().await.unwrap();
            assert!(
                repo.client.session().core().issue().is_none(),
                "document edit rejected: {:?}",
                repo.client.session().core().issue()
            );
        }
    })
    .await
    .expect("document change did not reach the runtime");
    assert_eq!(confirmed(repo).sequence, before + 1);
}

#[tokio::test]
async fn denied_gitfile_inspection_differs_from_a_missing_checkout_and_preserves_it() {
    let mut repo = Repository::start().await;
    let unreadable = repo.create("unreadable-checkout").await;
    let missing = repo.create("missing-checkout").await;
    let parked = repo.fixture.root().join("parked");
    fs::rename(path(&missing), &parked).unwrap();
    let gitfile = path(&unreadable).join(".git");
    let gitfile_bytes = fs::read(&gitfile).unwrap();
    let original_mode = fs::metadata(&gitfile).unwrap().permissions();
    fs::set_permissions(&gitfile, fs::Permissions::from_mode(0o000)).unwrap();
    let inspection = fs::read(&gitfile);
    let inventory = repo.client.repository_worktrees().await;
    let denied_removal = repo
        .client
        .repository_remove_worktree(&removal(&unreadable))
        .await;
    fs::set_permissions(&gitfile, original_mode).unwrap();

    assert_eq!(inspection.unwrap_err().kind(), ErrorKind::PermissionDenied);
    let inventory = inventory.unwrap();
    let checkout = |tree: &LinkedWorktree| {
        &inventory
            .linked
            .iter()
            .find(|row| row.registration == tree.registration)
            .unwrap()
            .checkout
    };
    assert_eq!(*checkout(&unreadable), LinkedCheckout::Unverified);
    assert!(matches!(checkout(&missing), LinkedCheckout::Missing { .. }));
    let error = denied_removal.unwrap_err();
    let DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error)) = error else {
        panic!("expected a remote refusal for denied checkout inspection: {error}");
    };
    assert_eq!(error.code, RpcErrorCode::Unauthorized);
    assert_eq!(fs::read(gitfile).unwrap(), gitfile_bytes);
    assert_eq!(
        fs::read(path(&unreadable).join("note.txt")).unwrap(),
        b"baseline\n"
    );
    assert_eq!(fs::read(parked.join("note.txt")).unwrap(), b"baseline\n");
    assert!(
        repo.client
            .repository_worktrees()
            .await
            .unwrap()
            .archives
            .is_empty()
    );
    println!(
        "permission-denied checkout is Unverified and removal is Unauthorized; missing checkout remains distinct"
    );
    repo.finish().await;
}

#[tokio::test]
async fn archive_preserves_the_checkout_while_a_confirmed_panel_is_bound() {
    let mut repo = Repository::start().await;
    let tree = repo.create("active-checkout").await;
    let worktree_id = timeout(Duration::from_secs(8), async {
        loop {
            if let Some((id, _)) = confirmed(&repo)
                .document
                .worktrees
                .iter()
                .find(|(_, worktree)| Path::new(&worktree.path) == path(&tree))
            {
                break id.clone();
            }
            repo.client.step().await.unwrap();
        }
    })
    .await
    .expect("ready worktree was not published to the document client");
    let panel = PanelId::new("bound-worktree-panel").unwrap();
    submit(
        &mut repo,
        Operation::CreatePanel {
            id: panel.clone(),
            panel: Panel {
                kind: PanelKind::Surface,
                title: "Bound worktree".into(),
                canvas: None,
                worktree: Some(worktree_id.clone()),
                fields: Default::default(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("bound-worktree-stack").unwrap(),
            },
        },
    )
    .await;
    let at_confirmation = confirmed(&repo).sequence;
    assert_eq!(
        confirmed(&repo).document.panels[&panel].worktree.as_ref(),
        Some(&worktree_id)
    );
    let consent = removal(&tree);
    let refusal = repo
        .client
        .repository_remove_worktree(&consent)
        .await
        .unwrap_err();
    assert_conflict(
        refusal,
        "Git worktree is bound to a panel or its binding is uncertain",
    );
    assert_eq!(confirmed(&repo).sequence, at_confirmation);
    assert!(confirmed(&repo).document.panels.contains_key(&panel));
    assert_eq!(
        fs::read(path(&tree).join("note.txt")).unwrap(),
        b"baseline\n"
    );
    assert!(
        repo.client
            .repository_worktrees()
            .await
            .unwrap()
            .archives
            .is_empty()
    );

    submit(&mut repo, Operation::RemovePanel { id: panel }).await;
    let archived = repo
        .client
        .repository_remove_worktree(&consent)
        .await
        .unwrap();
    assert_eq!(archived.registration, tree.registration);
    assert_eq!(archived.state, WorktreeArchiveState::Recoverable);
    assert!(!path(&tree).exists());
    println!("the same checkout and consent archived only after the bound panel was removed");
    repo.finish().await;
}
