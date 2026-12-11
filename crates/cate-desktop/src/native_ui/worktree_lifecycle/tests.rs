use super::*;
use cate_model::{Panel, PanelId, PanelKind, Worktree};
use cate_protocol::repository_rpc::LinkedWorktree;

const PRIMARY_TIP: &str = "1111111111111111111111111111111111111111";
const LINKED_TIP: &str = "2222222222222222222222222222222222222222";

fn branch(name: &str, commit: &str) -> Branch {
    Branch {
        name: FilePath::Utf8(format!("refs/heads/{name}")),
        commit: commit.into(),
        remote: false,
    }
}

fn inventory(name: &str, commit: &str) -> BranchInventory {
    BranchInventory {
        repository_present: true,
        current: Some(FilePath::Utf8(format!("refs/heads/{name}"))),
        head: Some(commit.into()),
        branches: vec![branch(name, commit)],
    }
}

fn fixture() -> (Document, WorktreeId, WorktreeInventory) {
    let mut document = Document::default();
    let id = WorktreeId::new("feature").unwrap();
    document.worktrees.insert(
        id.clone(),
        Worktree {
            path: "/work/.cate/worktrees/feature".into(),
            color: "cyan".into(),
            label: Some("Feature A".into()),
            pr_number: None,
            status: WorktreeStatus::Ready,
        },
    );
    let inventory = WorktreeInventory {
        repository_present: true,
        linked: vec![LinkedWorktree {
            registration: FilePath::Utf8("feature".into()),
            locked: false,
            checkout: LinkedCheckout::Ready {
                path: FilePath::Utf8("/work/.cate/worktrees/feature".into()),
            },
            observation: Some("a".repeat(64)),
        }],
        records: Vec::new(),
        archives: Vec::new(),
    };
    (document, id, inventory)
}

fn selection() -> WorktreeRepositorySelection {
    WorktreeRepositorySelection {
        registration: FilePath::Utf8("feature".into()),
        observation: "a".repeat(64),
    }
}

/// Legacy `toBranchName` within the runtime's managed checkout rule.
#[test]
fn checkout_names_are_lowercase_dashed_and_bounded() {
    assert_eq!(
        checkout_name("  Fix Login Bug! ").as_deref(),
        Some("fix-login-bug")
    );
    assert_eq!(checkout_name("feature/a_b").as_deref(), Some("feature-a_b"));
    assert_eq!(checkout_name("--x").as_deref(), Some("x"));
    assert_eq!(checkout_name("   ").as_deref(), None);
    assert_eq!(checkout_name("!!!").as_deref(), None);
    assert_eq!(
        checkout_name(&"a".repeat(80)).map(|name| name.len()),
        Some(64)
    );
}

/// Legacy "merges the worktree's branch into base after asking": the
/// confirmation names both short branches and carries the exact observed
/// branch tips and checkout the runtime checks.
#[test]
fn a_merge_confirmation_carries_the_observed_branches() {
    let (document, id, _) = fixture();
    let confirmation = merge_confirmation(
        &document,
        &id,
        selection(),
        &inventory("main", PRIMARY_TIP),
        &inventory("feature", LINKED_TIP),
    )
    .unwrap();
    assert_eq!(confirmation.message, "Merge feature into main?");
    assert_eq!(confirmation.confirm, "Merge");
    assert_eq!(
        confirmation.action,
        Confirmed::Merge {
            id,
            request: MergeWorktreeRequest {
                source_checkout: selection(),
                source: branch("feature", LINKED_TIP),
                destination: branch("main", PRIMARY_TIP),
            },
        }
    );
}

#[test]
fn a_merge_needs_two_attached_distinct_branches() {
    let (document, id, _) = fixture();
    let mut detached = inventory("feature", LINKED_TIP);
    detached.current = None;
    assert!(
        merge_confirmation(
            &document,
            &id,
            selection(),
            &inventory("main", PRIMARY_TIP),
            &detached
        )
        .unwrap_err()
        .starts_with("Could not resolve the base branch")
    );
    assert!(
        merge_confirmation(
            &document,
            &id,
            selection(),
            &inventory("main", PRIMARY_TIP),
            &inventory("main", PRIMARY_TIP),
        )
        .is_err()
    );
}

#[test]
fn discard_verifies_each_checkout_and_refuses_while_panels_are_bound() {
    let (mut document, id, inventory) = fixture();
    let confirmation =
        discard_confirmation(&document, &inventory, std::slice::from_ref(&id)).unwrap();
    assert_eq!(confirmation.message, "Discard “Feature A”?");
    assert_eq!(
        confirmation.action,
        Confirmed::Discard(vec![Discard {
            id: id.clone(),
            label: "Feature A".into(),
            request: RemoveWorktreeRequest {
                registration: FilePath::Utf8("feature".into()),
                observation: "a".repeat(64),
            },
        }])
    );

    let mut unverified = inventory.clone();
    unverified.linked[0].observation = None;
    assert_eq!(
        discard_confirmation(&document, &unverified, std::slice::from_ref(&id)).unwrap_err(),
        "Cate could not verify “Feature A”."
    );
    assert_eq!(
        discard_confirmation(
            &document,
            &WorktreeInventory {
                linked: Vec::new(),
                ..inventory.clone()
            },
            std::slice::from_ref(&id)
        )
        .unwrap_err(),
        "Git no longer lists “Feature A”."
    );

    document.panels.insert(
        PanelId::new("terminal").unwrap(),
        Panel {
            kind: PanelKind::Terminal,
            title: "Terminal".into(),
            canvas: None,
            worktree: Some(id.clone()),
            fields: Default::default(),
        },
    );
    assert_eq!(
        discard_confirmation(&document, &inventory, &[id]).unwrap_err(),
        "Close the 1 panel open in “Feature A” first."
    );
}

/// One operation at a time: a request while another runs or while a
/// confirmation is open is dropped; Cancel and Confirm answer only the
/// confirmation shown.
#[test]
fn requests_wait_for_the_running_operation_and_the_open_confirmation() {
    let (document, id, inventory) = fixture();
    let mut session = WorktreeLifecycle::default();
    session.act(WorktreeIntent::PrepareDiscard(vec![id.clone()]));
    assert!(session.pending());
    assert_eq!(
        session.screen().busy,
        Some(WorktreeBusy::Worktree(id.clone()))
    );
    session.act(WorktreeIntent::Create {
        name: "other".into(),
    });
    assert!(matches!(session.job, Some(Job::PrepareDiscard(_))));

    // As step does once the confirmation is prepared.
    session.job = None;
    let shown =
        Arc::new(discard_confirmation(&document, &inventory, std::slice::from_ref(&id)).unwrap());
    session.screen.confirmation = Some(Arc::clone(&shown));
    session.act(WorktreeIntent::Update(id.clone()));
    assert!(!session.pending());

    let stale =
        Arc::new(discard_confirmation(&document, &inventory, std::slice::from_ref(&id)).unwrap());
    session.act(WorktreeIntent::Confirm(Arc::clone(&stale)));
    assert!(
        !session.pending(),
        "only the shown confirmation is answered"
    );
    session.act(WorktreeIntent::Confirm(Arc::clone(&shown)));
    assert!(matches!(&session.job, Some(Job::Apply(applied)) if Arc::ptr_eq(applied, &shown)));
    assert!(session.screen().confirmation.is_none());

    session.job = None;
    session.screen.confirmation = Some(Arc::clone(&shown));
    session.act(WorktreeIntent::Cancel(shown));
    assert_eq!(session.screen(), &WorktreeLifecycleScreen::default());
    session.screen.error = Some("x".into());
    session.act(WorktreeIntent::DismissError);
    assert!(session.screen().error.is_none());
}
