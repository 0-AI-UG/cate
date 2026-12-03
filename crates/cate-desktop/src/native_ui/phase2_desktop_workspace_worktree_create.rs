#[test]
#[ignore = "gap: repository-worktree-form-sanitized-label"]
fn typed_worktree_form_name_binds_the_selected_base_before_submission() {
    let commit = "a".repeat(40);
    let intent = |name| super::create_worktree_intent(name, &commit);
    let ordinary = intent("fix-login").expect("an ordinary ref must submit to the selected base");
    assert_eq!(ordinary.name, "fix-login");
    assert_eq!(ordinary.commit, commit);
    assert!(intent("  !! ").is_none());

    let named =
        intent("fix login").expect("the form must accept the person's spaced worktree name");
    assert_eq!(named.name, "fix-login");
    assert_eq!(named.commit, commit);
}
