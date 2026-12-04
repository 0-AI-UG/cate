use super::*;

#[test]
fn inventory_distinguishes_live_unadopted_missing_and_durably_pending_checkouts() {
    let (_fixture, root, storage, commit) = repo();
    let identity = directory_id(&root).unwrap();
    let cancelled = AtomicBool::new(false);
    let live = create(&root, &storage, "live", &commit, &cancelled, identity).unwrap();
    let missing = create(&root, &storage, "missing", &commit, &cancelled, identity).unwrap();
    let parked = root.parent().unwrap().join("parked");
    fs::rename(root.join(MANAGED_ROOT).join("missing"), &parked).unwrap();
    let external = root.parent().unwrap().join("external");
    git(
        &root,
        &[
            "worktree",
            "add",
            "--detach",
            external.to_str().unwrap(),
            "HEAD",
        ],
    );
    prepare(
        &root, &storage, "pending", &commit, &cancelled, identity, None,
    )
    .unwrap();

    let inventory = super::super::super::list(&root, &storage).unwrap();
    assert_eq!(inventory.linked.len(), 3);
    assert!(inventory.linked.contains(&live));
    let checkout = |name: &str| {
        inventory
            .linked
            .iter()
            .find(|row| row.registration == FilePath::Utf8(name.into()))
            .unwrap()
    };
    assert_eq!(
        checkout("external").checkout,
        LinkedCheckout::Ready {
            path: native(external.as_os_str()).unwrap()
        },
    );
    assert_eq!(
        checkout("missing").checkout,
        LinkedCheckout::Missing {
            path: native(root.join(MANAGED_ROOT).join("missing").as_os_str()).unwrap()
        },
    );
    assert_eq!(inventory.records.len(), 3);
    for record in [
        WorktreeRecord::Managed {
            registration: live.registration.clone(),
        },
        WorktreeRecord::Stale {
            registration: missing.registration,
        },
        WorktreeRecord::Creating {
            registration: FilePath::Utf8("pending".into()),
        },
    ] {
        assert!(inventory.records.contains(&record), "{inventory:?}");
    }
    assert_eq!(git(&root, &["symbolic-ref", "--short", "HEAD"]), "main");
    assert_eq!(
        fs::read(parked.join("note")).unwrap(),
        b"selected content\n"
    );
    assert!(!root.join(MANAGED_ROOT).join("pending").exists());

    let mut document = cate_model::Document::default();
    let (id, mut record, archived) = document_publication(&storage, &live)
        .unwrap()
        .unwrap()
        .into_document_record(&document);
    assert!(!archived);
    assert_eq!(
        record.path,
        root.join(MANAGED_ROOT).join("live").to_str().unwrap()
    );
    record.label = Some("F".into());
    document
        .apply_batch(
            &cate_model::Batch {
                operations: vec![cate_model::Operation::SetWorktree {
                    id: id.clone(),
                    worktree: record,
                }],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    assert_eq!(document.worktrees[&id].label.as_deref(), Some("F"));
    assert_eq!(document.worktrees.len(), 1);

    let ready = reconcile(&root, &storage, "pending", &cancelled, identity).unwrap();
    let after = super::super::super::list(&root, &storage).unwrap();
    assert!(after.linked.contains(&ready));
    assert!(after.records.contains(&WorktreeRecord::Managed {
        registration: ready.registration
    }));
    assert!(
        !after
            .records
            .iter()
            .any(|record| matches!(record, WorktreeRecord::Creating { .. }))
    );
    println!(
        "real Git inventory distinguished unadopted, stale, and pending records; reconciliation published the pending checkout"
    );
}

#[test]
#[ignore = "gap: worktree-contract-free-text-naming"]
fn worktree_creation_derives_git_branch_and_folder_from_legacy_free_text() {
    let (_fixture, root, storage, commit) = repo();
    let identity = directory_id(&root).unwrap();
    let cancelled = AtomicBool::new(false);
    let explicit = create(
        &root,
        &storage,
        "explicit-name",
        &commit,
        &cancelled,
        identity,
    )
    .unwrap();
    assert_ready(&root, "explicit-name", explicit);
    let requests = [
        (
            "  fix the login bug ",
            "fix-the-login-bug",
            "fix-the-login-bug",
        ),
        ("feat/x", "feat/x", "feat-x"),
    ];
    let outcomes: Vec<_> = requests
        .iter()
        .map(|(input, _, _)| create(&root, &storage, input, &commit, &cancelled, identity))
        .collect();
    assert!(
        outcomes.iter().all(Result::is_ok),
        "free-text names should resolve to distinct branch and folder names: {outcomes:?}"
    );
    for ((_, branch, folder), outcome) in requests.into_iter().zip(outcomes) {
        let target = assert_ready(&root, folder, outcome.unwrap());
        assert_eq!(git(&target, &["symbolic-ref", "--short", "HEAD"]), branch);
    }
}
