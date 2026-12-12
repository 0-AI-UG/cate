use super::*;

#[test]
fn checking_a_submission_does_not_write_either_a_new_login_or_a_replacement() {
    let (store, _) = store();
    let draft = input(
        "https://example.test/login",
        "fixture-account",
        "initial fixture value",
    );

    assert_eq!(
        store.save_disposition(&draft).unwrap(),
        SaveDisposition::Create
    );
    assert!(store.list().unwrap().is_empty());
    let saved = store.save(&draft).unwrap();
    assert_eq!(saved.disposition, SaveDisposition::Create);
    assert_eq!(
        store.save_disposition(&draft).unwrap(),
        SaveDisposition::Unchanged
    );

    let replacement = input(
        "https://example.test/change",
        "fixture-account",
        "replacement fixture value",
    );
    assert_eq!(
        store.save_disposition(&replacement).unwrap(),
        SaveDisposition::Update
    );
    let unchanged = store.reveal(&saved.credential).unwrap().unwrap();
    assert!(*unchanged == *draft.password);
    assert_eq!(
        store.list().unwrap(),
        std::slice::from_ref(&saved.credential)
    );

    let updated = store.save(&replacement).unwrap();
    assert_eq!(updated.disposition, SaveDisposition::Update);
    assert_eq!(updated.credential, saved.credential);
    let replaced = store.reveal(&saved.credential).unwrap().unwrap();
    assert!(*replaced == *replacement.password);
}

#[test]
fn suggestions_and_explicit_fill_use_the_selected_workspace_profile() {
    let vault = Arc::new(MemoryVault::default());
    let selected = PasswordStore::new(Box::new(Shared(vault.clone())), "local-selected").unwrap();
    let other = PasswordStore::new(Box::new(Shared(vault)), "local-other").unwrap();
    let page = "https://example.test/login";
    let selected_draft = input(page, "selected account", "selected fixture value");
    let other_draft = input(page, "other account", "other fixture value");
    let selected_login = selected.save(&selected_draft).unwrap().credential;
    let other_login = other.save(&other_draft).unwrap().credential;

    assert_eq!(
        selected.suggestions(page).unwrap(),
        std::slice::from_ref(&selected_login)
    );
    assert_eq!(
        other.suggestions(page).unwrap(),
        std::slice::from_ref(&other_login)
    );
    assert!(selected.for_fill(&other_login, page).unwrap().is_none());
    assert!(other.for_fill(&selected_login, page).unwrap().is_none());
    let fill = selected.for_fill(&selected_login, page).unwrap().unwrap();
    assert_eq!(fill.username, selected_login.username);
    assert!(*fill.password == *selected_draft.password);
}

#[test]
fn a_selected_login_releases_no_secret_for_a_different_or_missing_origin() {
    let (store, _) = store();
    let original = "https://form.example.test/login";
    let mut draft = input(original, "fixture-account", "fixture value");
    draft.username_element = "username-first".into();
    let login = store.save(&draft).unwrap().credential;
    assert_eq!(
        store.suggestions(original).unwrap(),
        std::slice::from_ref(&login)
    );
    for moved in [
        "",
        "https://other.example.test/login",
        "https://form.example.test.other.test/login",
        "http://form.example.test/login",
        "https://form.example.test:8443/login",
    ] {
        assert!(store.for_fill(&login, moved).unwrap().is_none(), "{moved}");
    }

    let same_origin = store
        .for_fill(&login, "https://form.example.test/next")
        .unwrap()
        .unwrap();
    assert_eq!(same_origin.username_element, "username-first");
    assert!(*same_origin.password == *draft.password);
}
