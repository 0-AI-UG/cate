use super::*;
use cate_model::{Panel, PanelId, PanelKind, Worktree, WorktreeStatus};
use cate_protocol::repository_rpc::{LinkedWorktree, WorktreeReport};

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

/// Reports arrive apart and block nothing; publishing the primary checkout
/// marks the primary row busy.
#[test]
fn reports_fill_in_by_path_and_publishing_runs_on_one_row() {
    let mut session = WorktreeLifecycle::default();
    session.act(WorktreeIntent::LoadReports(
        WorktreePullRequestsRequest::default(),
    ));
    assert!(!session.pending() && session.reports_wanted.is_some());
    let mut reports = Reports::default();
    let path = FilePath::Utf8("/w/topic".into());
    let missing = WorktreeId::new("gone").unwrap();
    let answer = |checkouts| WorktreeReports {
        repository_present: true,
        checkouts,
        missing: BTreeSet::from([missing.clone()]),
    };
    reports.summarize(answer(vec![
        WorktreeReport {
            path: None,
            summary: CheckoutSummary::default(),
        },
        WorktreeReport {
            path: Some(path.clone()),
            summary: CheckoutSummary {
                ahead: 2,
                ..CheckoutSummary::default()
            },
        },
    ]));
    assert!(reports.missing.contains(&missing) && !reports.plain_folder);
    let pull = WorktreePullRequest {
        path,
        number: 7,
        state: cate_protocol::repository_rpc::PullRequestState::Open,
        draft: false,
        url: "https://github.com/o/r/pull/7".into(),
    };
    reports.find_pull_requests(vec![pull]);
    assert_eq!(reports.summaries[&Some("/w/topic".to_owned())].ahead, 2);
    assert!(reports.summaries.contains_key(&None));
    assert_eq!(reports.pull_requests["/w/topic"].number, 7);
    // A later answer replaces the earlier one.
    reports.summarize(WorktreeReports {
        repository_present: false,
        checkouts: Vec::new(),
        missing: BTreeSet::new(),
    });
    assert!(reports.summaries.is_empty() && reports.pull_requests.len() == 1);
    assert!(reports.missing.is_empty() && reports.plain_folder);

    session.act(WorktreeIntent::ShowError("no".into()));
    assert_eq!(session.screen().error.as_deref(), Some("no"));
    session.act(WorktreeIntent::Publish(None));
    assert_eq!(session.screen().busy, Some(WorktreeBusy::Primary));
    assert_eq!(session.screen().error, None);
    let topic = WorktreeId::new("topic").unwrap();
    session.act(WorktreeIntent::CreatePullRequest(Some(topic)));
    assert!(
        matches!(session.job, Some(Job::Publish(None))),
        "one at a time"
    );
}

/// Legacy `prepareWorktreeClose`: one panel that asks keeps every entry.
#[test]
fn cleaning_up_runs_alone_and_stops_at_a_panel_that_asks() {
    let mut session = WorktreeLifecycle::default();
    session.act(WorktreeIntent::ForgetMissing {
        targets: DiscardTargets::default(),
        all: true,
    });
    assert_eq!(session.screen().busy, Some(WorktreeBusy::Repository));
    session.act(WorktreeIntent::Initialize);
    assert!(matches!(
        session.job,
        Some(Job::ForgetMissing { all: true, .. })
    ));

    let gone = WorktreeId::new("gone").unwrap();
    let shell = PanelId::new("shell").unwrap();
    let mut document = Document::default();
    document.panels.insert(
        shell.clone(),
        Panel {
            kind: PanelKind::Terminal,
            title: "Terminal".into(),
            canvas: None,
            worktree: Some(gone.clone()),
            fields: Default::default(),
        },
    );
    let mut targets = DiscardTargets {
        worktrees: vec![gone.clone()],
        asking: BTreeSet::new(),
    };
    assert!(nothing_asks(&document, &targets, &gone).is_ok());
    targets.asking.insert(shell);
    assert!(nothing_asks(&document, &targets, &gone).is_err());
}

/// The form shows the bases as they arrive, next to whatever else runs.
#[test]
fn a_refresh_keeps_the_bases_it_replaces_until_the_answer() {
    let mut session = WorktreeLifecycle::default();
    session.act(WorktreeIntent::LoadBases { fetch: false });
    assert!(!session.pending(), "loading blocks nothing");
    assert_eq!(session.bases_wanted, Some(false));
    assert!(session.screen().bases.loading);
    let list = WorktreeBases {
        branches: inventory("main", PRIMARY_TIP),
        pull_requests: Vec::new(),
    };
    session.accept_bases(Ok(list.clone()));
    let shown = session.screen().bases.clone();
    assert_eq!(shown.list.as_deref(), Some(&list));
    assert!(!shown.loading);

    session.act(WorktreeIntent::LoadBases { fetch: true });
    assert!(session.screen().bases.loading);
    assert_eq!(session.screen().bases.list.as_deref(), Some(&list));
    session.accept_bases(Err(RpcError {
        code: cate_protocol::RpcErrorCode::Conflict,
        message: "Permission denied (publickey).".into(),
    }));
    let bases = &session.screen().bases;
    assert_eq!(bases.list.as_deref(), Some(&list));
    assert_eq!(
        bases.error.as_deref(),
        Some("Permission denied (publickey).")
    );

    // An answer still to come is waited for, a lost request asked again.
    session.act(WorktreeIntent::LoadBases { fetch: true });
    session.bases_wanted = None;
    session.settle_bases(None, true);
    assert_eq!(session.bases_wanted, None);
    session.settle_bases(None, false);
    assert_eq!(session.bases_wanted, Some(false));
    assert!(session.screen().bases.loading);
    session.bases_wanted = None;
    session.settle_bases(Some(Ok(list.clone())), false);
    assert!(!session.screen().bases.loading);
    session.settle_bases(None, false);
    assert_eq!(session.bases_wanted, None, "nothing is loading");

    // Opening the form again starts over.
    session.act(WorktreeIntent::LoadBases { fetch: false });
    assert_eq!(session.screen().bases.list, None);
    assert_eq!(session.screen().bases.error, None);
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

fn targets(worktrees: &[&WorktreeId]) -> DiscardTargets {
    DiscardTargets {
        worktrees: worktrees.iter().map(|id| (*id).clone()).collect(),
        ..DiscardTargets::default()
    }
}

/// Legacy `discardWorktrees`: the confirmation names what is lost, and the
/// request carries what was shown.
#[test]
fn one_confirmation_names_everything_a_discard_loses() {
    let (mut document, id, _) = fixture();
    let clean = CheckoutSummary {
        branch: Some(FilePath::Utf8("refs/heads/feature".into())),
        ..CheckoutSummary::default()
    };
    let confirm = |document: &Document, targets: &DiscardTargets, checkout, close| {
        discard_confirmation(document, targets, vec![checkout], close).unwrap()
    };
    let shown = confirm(
        &document,
        &targets(&[&id]),
        Checkout::Known(clean.clone()),
        true,
    );
    assert_eq!(shown.message, "Discard “Feature A”?");
    assert_eq!(
        shown.detail,
        "This deletes the parallel branch and everything in it."
    );
    assert_eq!(
        shown.action,
        Confirmed::Discard(vec![Discard {
            label: "Feature A".into(),
            branch: Some("feature".into()),
            request: DiscardWorktreeRequest {
                worktree: id.clone(),
                shown: Some(clean.clone()),
                discard: BTreeSet::new(),
            },
        }])
    );

    let mut add = |name: &str, kind, worktree: Option<&WorktreeId>| {
        let panel = PanelId::new(name).unwrap();
        document.panels.insert(
            panel.clone(),
            Panel {
                kind,
                title: name.into(),
                canvas: None,
                worktree: worktree.cloned(),
                fields: Default::default(),
            },
        );
        panel
    };
    let terminal = add("terminal", PanelKind::Terminal, Some(&id));
    add("editor", PanelKind::Editor, Some(&id));
    let elsewhere = add("elsewhere", PanelKind::Terminal, None);
    let dirty = Checkout::Known(CheckoutSummary {
        untracked: 1,
        unshared: 2,
        ..clean
    });
    let mut asked = DiscardTargets {
        asking: [elsewhere].into(),
        ..targets(&[&id])
    };
    assert_eq!(
        confirm(&document, &asked, dirty.clone(), true).detail,
        "This deletes the parallel branch and everything in it.\n\
         Its 2 open panels will be closed.\n\
         WARNING: uncommitted changes here will be lost.\n\
         WARNING: 2 unpublished commits will be lost."
    );
    assert!(
        confirm(&document, &asked, dirty.clone(), false)
            .detail
            .contains("Its 2 open panels will move to the primary checkout.")
    );

    // A running program or unsaved text is never ended by this answer.
    asked.asking.insert(terminal);
    assert_eq!(
        discard_confirmation(&document, &asked, vec![dirty], true).unwrap_err(),
        "Close the running programs and unsaved files in “Feature A” first."
    );
}

#[test]
fn a_missing_or_unreadable_checkout_says_so() {
    let (mut document, id, _) = fixture();
    let other = WorktreeId::new("other").unwrap();
    let mut record = document.worktrees[&id].clone();
    record.label = None;
    record.path = "/work/.cate/worktrees/other".into();
    document.worktrees.insert(other.clone(), record);
    let shown = discard_confirmation(
        &document,
        &targets(&[&id, &other]),
        vec![Checkout::Missing, Checkout::Unknown],
        true,
    )
    .unwrap();
    assert_eq!(shown.message, "Delete 2 worktrees?");
    assert!(
        shown.detail.starts_with(
            "This deletes their checkouts and branches and closes their panels.\n\n\
             “Feature A”\nThe worktree folder is missing. Its saved entry will be cleaned up.\n\n\
             “other”\nWARNING: Git status could not be read."
        ),
        "{}",
        shown.detail
    );
    let Confirmed::Discard(entries) = &shown.action else {
        panic!("{shown:?}");
    };
    assert!(entries.iter().all(|entry| entry.request.shown.is_none()));
    assert!(discard_confirmation(&document, &targets(&[]), Vec::new(), true).is_err());
}

/// One operation at a time: a request while another runs or while a
/// confirmation is open is dropped; Cancel and Confirm answer only the
/// confirmation shown.
#[test]
fn requests_wait_for_the_running_operation_and_the_open_confirmation() {
    let (document, id, _) = fixture();
    let confirmation = || {
        let checkouts = vec![Checkout::Missing];
        Arc::new(discard_confirmation(&document, &targets(&[&id]), checkouts, true).unwrap())
    };
    let mut session = WorktreeLifecycle::default();
    session.act(WorktreeIntent::PrepareDiscard(targets(&[&id])));
    assert!(session.pending());
    assert_eq!(
        session.screen().busy,
        Some(WorktreeBusy::Worktree(id.clone()))
    );
    session.act(WorktreeIntent::Create(StartWorktreeRequest {
        name: "other".into(),
        from: cate_protocol::repository_rpc::WorktreeBase::Head,
    }));
    assert!(matches!(session.job, Some(Job::PrepareDiscard(_))));

    // As step does once the confirmation is prepared.
    session.job = None;
    let shown = confirmation();
    session.screen.confirmation = Some(Arc::clone(&shown));
    session.act(WorktreeIntent::Update(id.clone()));
    assert!(!session.pending());

    let stale = confirmation();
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
