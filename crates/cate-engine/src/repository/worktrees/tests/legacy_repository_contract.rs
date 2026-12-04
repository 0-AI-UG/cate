use super::*;

#[test]
#[ignore = "gap: worktree-contract-most-specific-root"]
fn terminal_links_resolve_to_the_most_specific_owned_checkout() {
    let (_fixture, root, storage, outer) = repo();
    let inner = outer.join("vendor");
    git(
        &root,
        &[
            "worktree",
            "add",
            "--detach",
            inner.to_str().unwrap(),
            "HEAD",
        ],
    );
    let mut adopted = Vec::new();
    for linked in inventory(&root).unwrap().linked {
        let request = AdoptWorktreeRequest {
            registration: linked.registration,
            observation: linked.observation.unwrap(),
        };
        adopt(&root, &storage, request.clone()).unwrap();
        adopted.push(request.registration);
    }
    assert_eq!(
        adopted,
        [
            FilePath::Utf8("external".into()),
            FilePath::Utf8("vendor".into())
        ]
    );

    let outer_file = outer.join("note.txt").canonicalize().unwrap();
    let inner_file = inner.join("note.txt").canonicalize().unwrap();
    let (outer_selection, outer_relative) =
        linked_checkout_file(&root, &storage, &outer_file).unwrap();
    assert_eq!(
        outer_selection.registration,
        FilePath::Utf8("external".into())
    );
    assert_eq!(outer_relative, FilePath::Utf8("note.txt".into()));
    let unrelated = root.parent().unwrap().join("unrelated.txt");
    fs::write(&unrelated, "outside all checkouts").unwrap();
    assert!(linked_checkout_file(&root, &storage, &unrelated.canonicalize().unwrap()).is_none());
    let (inner_selection, inner_relative) =
        linked_checkout_file(&root, &storage, &inner_file).unwrap();
    assert_eq!(
        inner_selection.registration,
        FilePath::Utf8("vendor".into())
    );
    assert_eq!(inner_relative, FilePath::Utf8("note.txt".into()));
}
