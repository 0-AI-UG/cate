//! Ported from legacy src/services/browser/runtime/passwords.test.ts, with
//! exact-origin matching in place of registrable-domain sharing.
use super::*;
use std::sync::Arc;

mod phase2_browser_native_credentials;

struct Shared(Arc<MemoryVault>);
impl PasswordVault for Shared {
    fn accounts(&self) -> io::Result<Vec<String>> {
        self.0.accounts()
    }
    fn load(&self, account: &str) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        self.0.load(account)
    }
    fn store(&self, account: &str, item: &[u8]) -> io::Result<()> {
        self.0.store(account, item)
    }
    fn delete(&self, account: &str) -> io::Result<bool> {
        self.0.delete(account)
    }
}

const PROFILE: &str = "local-fixture";

fn store() -> (PasswordStore, Arc<MemoryVault>) {
    let vault = Arc::new(MemoryVault::default());
    (
        PasswordStore::new(Box::new(Shared(vault.clone())), PROFILE).unwrap(),
        vault,
    )
}

fn input(origin: &str, username: &str, password: &str) -> CredentialInput {
    CredentialInput {
        origin: origin.into(),
        username: username.into(),
        password: Zeroizing::new(password.into()),
        username_element: String::new(),
        password_element: String::new(),
    }
}

#[test]
fn creates_updates_and_deduplicates_credentials() {
    let (store, _) = store();
    let mut login = input(
        "https://example.com/login",
        "person@example.com",
        "first secret",
    );
    login.username_element = "email".into();
    login.password_element = "password".into();
    assert_eq!(
        store.save_disposition(&login).unwrap(),
        SaveDisposition::Create
    );
    let created = store.save(&login).unwrap();
    assert_eq!(created.disposition, SaveDisposition::Create);
    assert_eq!(created.credential.origin, "https://example.com");
    assert_eq!(
        store.save_disposition(&login).unwrap(),
        SaveDisposition::Unchanged
    );
    let again = store.save(&login).unwrap();
    assert_eq!(
        (again.disposition, &again.credential),
        (SaveDisposition::Unchanged, &created.credential)
    );

    login.password = Zeroizing::new("replacement secret".into());
    assert_eq!(
        store.save_disposition(&login).unwrap(),
        SaveDisposition::Update
    );
    let updated = store.save(&login).unwrap();
    assert_eq!(updated.disposition, SaveDisposition::Update);
    assert_eq!(updated.credential, created.credential);
    assert_eq!(store.list().unwrap().len(), 1);
    let fill = store
        .for_fill(&created.credential, "https://example.com/account")
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            fill.username.as_str(),
            fill.password.as_str(),
            fill.username_element.as_str()
        ),
        ("person@example.com", "replacement secret", "email")
    );
}

#[test]
#[ignore = "gap: browser-password-dedup-secure-siblings"]
fn identical_submissions_on_secure_sibling_hosts_do_not_duplicate_the_login() {
    let (store, _) = store();
    let root = store
        .save(&input("https://example.test", "me", "fixture"))
        .unwrap();
    let sibling = input("https://mail.example.test", "me", "fixture");
    for origin in [
        "http://mail.example.test",
        "https://mail.example.test:8443",
        "https://example.test.lookalike.test",
        "https://different.test",
    ] {
        assert_eq!(
            store
                .save_disposition(&input(origin, "me", "fixture"))
                .unwrap(),
            SaveDisposition::Create,
            "{origin}"
        );
    }
    assert_eq!(
        store
            .save_disposition(&input("https://mail.example.test", "other", "fixture"))
            .unwrap(),
        SaveDisposition::Create
    );
    let submission = store.save(&sibling).unwrap();
    assert_eq!(
        submission.disposition,
        SaveDisposition::Unchanged,
        "an identical submission on a secure sibling should reuse the saved login"
    );
    assert_eq!(submission.credential, root.credential);
    assert_eq!(store.list().unwrap(), [root.credential]);
}

#[test]
fn an_exact_origin_update_keeps_the_other_hosts_credential() {
    let (store, _) = store();
    let root_origin = "https://example.test";
    let mail_origin = "https://mail.example.test";
    let base_credential = store
        .save(&input(root_origin, "me", "root fixture"))
        .unwrap();
    let mail_input = input(mail_origin, "me", "mail fixture");
    assert_eq!(
        store.save_disposition(&mail_input).unwrap(),
        SaveDisposition::Create
    );
    let mail_credential = store.save(&mail_input).unwrap();
    assert_ne!(base_credential.credential, mail_credential.credential);

    let changed = input(mail_origin, "me", "root fixture");
    assert_eq!(
        store.save_disposition(&changed).unwrap(),
        SaveDisposition::Update
    );
    let updated = store.save(&changed).unwrap();
    assert_eq!(updated.credential, mail_credential.credential);
    assert_eq!(store.list().unwrap().len(), 2);

    assert_eq!(
        store.suggestions(mail_origin).unwrap(),
        std::slice::from_ref(&updated.credential)
    );
    assert_eq!(
        store
            .for_fill(&base_credential.credential, root_origin)
            .unwrap()
            .unwrap()
            .password
            .as_str(),
        "root fixture"
    );
    assert_eq!(
        store
            .for_fill(&updated.credential, mail_origin)
            .unwrap()
            .unwrap()
            .password
            .as_str(),
        "root fixture"
    );
    assert!(
        store
            .for_fill(&updated.credential, root_origin)
            .unwrap()
            .is_none()
    );
}

#[test]
fn private_public_suffix_tenants_cannot_suggest_or_fill_each_others_credentials() {
    let (store, _) = store();
    let saved = store
        .save(&input("https://alice.github.io", "me", "fixture"))
        .unwrap();
    assert_eq!(
        store
            .suggestions("https://alice.github.io/projects")
            .unwrap(),
        std::slice::from_ref(&saved.credential)
    );
    assert!(
        store
            .suggestions("https://bob.github.io")
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .for_fill(&saved.credential, "https://bob.github.io")
            .unwrap()
            .is_none()
    );
}

#[test]
fn suggestions_expose_usernames_for_the_exact_origin_only() {
    let (store, _) = store();
    let saved = store
        .save(&input("https://example.com", "me", "secret"))
        .unwrap();
    assert_eq!(
        store.suggestions("https://example.com/account").unwrap(),
        std::slice::from_ref(&saved.credential)
    );
    for url in [
        "http://example.com",
        "https://example.com:8443",
        "https://mail.example.com",
        "https://example.com.evil.com",
        "https://lookalike.example",
        "https://alice.github.io",
        "javascript:alert(1)",
    ] {
        assert!(store.suggestions(url).unwrap().is_empty(), "{url}");
        assert!(
            store.for_fill(&saved.credential, url).unwrap().is_none(),
            "{url}"
        );
    }
    // The default port is part of the same origin.
    assert_eq!(
        store
            .suggestions("https://EXAMPLE.com:443/x")
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn each_login_is_one_item_named_by_profile_origin_and_username() {
    let (store, vault) = store();
    store
        .save(&input("https://example.com/login", "me", "hunter2"))
        .unwrap();
    let listed = serde_json::to_string(&store.list().unwrap()).unwrap();
    assert!(!listed.contains("hunter2"));
    assert_eq!(
        vault.accounts().unwrap(),
        ["local-fixture\nhttps://example.com\nme"]
    );
    let item = vault
        .load("local-fixture\nhttps://example.com\nme")
        .unwrap()
        .unwrap();
    assert!(String::from_utf8_lossy(&item).contains("hunter2"));

    // Another profile's items share the vault but not the listing.
    let other = PasswordStore::new(Box::new(Shared(vault.clone())), "local-other").unwrap();
    assert!(other.list().unwrap().is_empty());
    other
        .save(&input("https://example.com", "me", "other"))
        .unwrap();
    assert_eq!(store.list().unwrap().len(), 1);
    assert_eq!(
        store
            .reveal(&SavedLogin {
                origin: "https://example.com".into(),
                username: "me".into()
            })
            .unwrap()
            .unwrap()
            .as_str(),
        "hunter2"
    );
    for profile in ["", "a\nb"] {
        assert!(PasswordStore::new(Box::new(MemoryVault::default()), profile).is_err());
    }
}

#[test]
fn usernames_with_line_breaks_round_trip() {
    let (store, _) = store();
    let saved = store
        .save(&input("https://example.com", "first\nsecond", "x"))
        .unwrap();
    assert_eq!(
        store.list().unwrap(),
        std::slice::from_ref(&saved.credential)
    );
    assert!(store.remove(&saved.credential).unwrap());
}

#[test]
fn rejects_invalid_entries() {
    let (store, _) = store();
    for bad in [
        input("javascript:alert(1)", "a", "secret"),
        input("https://example.com", "", ""),
        input("https://user:pw@example.com", "a", "secret"),
        input("ftp://example.com", "a", "secret"),
    ] {
        assert_eq!(store.save(&bad).unwrap_err(), PasswordError::Invalid);
    }
    let long = input(
        "https://example.com",
        "a",
        &"x".repeat(MAX_PASSWORD_BYTES + 1),
    );
    assert_eq!(store.save(&long).unwrap_err(), PasswordError::Invalid);
    assert!(store.list().unwrap().is_empty());
}

#[test]
fn keeps_credentials_saved_concurrently() {
    let (store, _) = store();
    let store = Arc::new(store);
    let workers: Vec<_> = [
        ("https://one.example", "one"),
        ("https://two.example", "two"),
    ]
    .into_iter()
    .map(|(origin, username)| {
        let store = store.clone();
        std::thread::spawn(move || store.save(&input(origin, username, "secret")).unwrap())
    })
    .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    let mut names: Vec<_> = store
        .list()
        .unwrap()
        .into_iter()
        .map(|row| row.username)
        .collect();
    names.sort();
    assert_eq!(names, ["one", "two"]);
}

#[test]
fn removes_and_clears() {
    let (store, _) = store();
    let first = store.save(&input("https://a.example", "a", "x")).unwrap();
    store.save(&input("https://b.example", "b", "y")).unwrap();
    assert!(store.remove(&first.credential).unwrap());
    assert!(!store.remove(&first.credential).unwrap());
    assert_eq!(
        store
            .list()
            .unwrap()
            .into_iter()
            .map(|row| row.username)
            .collect::<Vec<_>>(),
        ["b"]
    );
    store.clear().unwrap();
    assert!(store.list().unwrap().is_empty());
}

#[test]
fn a_corrupt_item_is_an_error_and_is_not_overwritten() {
    let (store, vault) = store();
    let account = "local-fixture\nhttps://a.example\na";
    vault.store(account, b"not json").unwrap();
    let login = SavedLogin {
        origin: "https://a.example".into(),
        username: "a".into(),
    };
    assert_eq!(
        store.reveal(&login).unwrap_err(),
        PasswordError::Storage(io::ErrorKind::InvalidData)
    );
    assert!(store.save(&input("https://a.example", "a", "x")).is_err());
    assert_eq!(&**vault.load(account).unwrap().unwrap(), b"not json");
    vault
        .store("local-fixture\nnot an origin\na", b"{}")
        .unwrap();
    assert_eq!(
        store.list().unwrap_err(),
        PasswordError::Storage(io::ErrorKind::InvalidData)
    );
}

#[test]
fn generated_passwords_are_distinct_and_use_every_character_class() {
    let made: Vec<_> = (0..50).map(|_| generate_password().unwrap()).collect();
    let distinct: std::collections::BTreeSet<_> = made.iter().map(|p| p.as_str()).collect();
    assert_eq!(distinct.len(), 50);
    for password in &made {
        assert_eq!(password.len(), 20);
        for set in PASSWORD_SETS {
            assert!(password.bytes().any(|byte| set.contains(&byte)), "{set:?}");
        }
    }
}

#[test]
fn a_refused_site_is_never_asked_about_and_an_import_counts_what_it_takes() {
    let (store, _) = store();
    let login = input("https://example.com/login", "me", "made-up");
    assert_eq!(store.offer(&login).unwrap(), SaveOffer::Create);
    store.never("https://example.com/other").unwrap();
    assert_eq!(store.offer(&login).unwrap(), SaveOffer::Nothing);
    assert_eq!(store.never_list().unwrap(), ["https://example.com"]);
    assert!(store.list().unwrap().is_empty());
    assert!(store.allow("https://example.com").unwrap());

    let result = store
        .import(&[
            input("https://example.com", "me", "made-up"),
            input("ftp://example.com", "me", "made-up"),
        ])
        .unwrap();
    assert_eq!((result.imported, result.skipped), (1, 1));
    assert_eq!(store.offer(&login).unwrap(), SaveOffer::Nothing);
    let changed = input("https://example.com", "me", "other");
    assert_eq!(store.offer(&changed).unwrap(), SaveOffer::Update);
    store.never("https://example.com").unwrap();
    store.clear().unwrap();
    assert!(store.list().unwrap().is_empty());
}
