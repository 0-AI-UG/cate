use super::*;
use cate_model::{Panel, PanelId, PanelKind, Worktree, WorktreeStatus};
use cate_protocol::repository_rpc::{CheckoutPlace, LinkedWorktree, WorktreeReport};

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
    let ask = WorktreePullRequestsRequest::default();
    session.act(WorktreeIntent::LoadReports(ask, Fetch::No));
    assert!(!session.working() && session.reports_wanted.is_some());
    let mut reports = Reports::default();
    let path = FilePath::Utf8("/w/topic".into());
    let answer = |checkouts| WorktreeReports {
        repository_present: true,
        checkouts,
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
    assert!(!reports.plain_folder);
    let pull = WorktreePullRequest {
        path,
        number: 7,
        state: cate_protocol::repository_rpc::PullRequestState::Open,
        draft: false,
        url: "https://github.com/o/r/pull/7".into(),
        checks: None,
        ahead: None,
    };
    reports.find_pull_requests(WorktreePullRequestReport {
        found: vec![pull],
        unknown: vec![FilePath::Utf8("/w/other".into())],
    });
    assert!(reports.unknown.contains("/w/other"));
    assert_eq!(reports.summaries[&Some("/w/topic".to_owned())].ahead, 2);
    assert!(reports.summaries.contains_key(&None));
    assert_eq!(reports.pull_requests["/w/topic"].number, 7);
    // A later answer replaces the earlier one.
    reports.summarize(WorktreeReports {
        repository_present: false,
        checkouts: Vec::new(),
    });
    assert!(reports.summaries.is_empty() && reports.pull_requests.len() == 1);
    assert!(reports.plain_folder);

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

#[test]
fn cleaning_up_runs_alone() {
    let mut session = WorktreeLifecycle::default();
    let all = ForgetMissingWorktreesRequest {
        worktree: None,
        discard: BTreeMap::new(),
    };
    session.act(WorktreeIntent::ForgetMissing(all.clone()));
    assert_eq!(session.screen().busy, Some(WorktreeBusy::Repository));
    session.act(WorktreeIntent::Initialize);
    assert!(matches!(&session.job, Some(Job::ForgetMissing(request)) if *request == all));
}

/// Saving an Editor while its worktree closes changes the checkout. That file
/// goes with it, as in legacy `discardWorktrees`; a new commit does not.
#[test]
fn a_file_saved_while_closing_goes_with_the_worktree() {
    let shown = CheckoutSummary {
        head: Some(LINKED_TIP.into()),
        unshared: 1,
        ..CheckoutSummary::default()
    };
    let saved = CheckoutSummary {
        unstaged: 1,
        ..shown.clone()
    };
    assert_eq!(after_asking(shown.clone(), saved.clone()), saved);
    for moved in [
        CheckoutSummary {
            head: Some(PRIMARY_TIP.into()),
            ..saved.clone()
        },
        CheckoutSummary {
            unshared: 2,
            ..saved.clone()
        },
    ] {
        assert_eq!(after_asking(shown.clone(), moved), shown);
    }
}

/// The form can create while GitHub still thinks, and says what failed.
#[test]
fn branches_and_pull_requests_arrive_apart() {
    let mut session = WorktreeLifecycle::default();
    session.act(WorktreeIntent::LoadBases);
    assert!(!session.working(), "loading blocks nothing");
    assert!(session.bases_wanted && session.screen().bases.loading);
    let list = WorktreeBases {
        branches: inventory("main", PRIMARY_TIP),
        default: None,
    };
    let ended = Arc::new(Notify::new());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let _inside = runtime.enter();
    session.pull_requests.start(&ended, std::future::pending());
    session.accept_branches(Ok(list.clone()));
    let bases = &session.screen().bases;
    assert_eq!(bases.list.as_deref(), Some(&list));
    assert!(bases.loading, "GitHub has not answered");
    session.accept_pull_requests(Err("No answer.".into()));
    let bases = &session.screen().bases;
    assert_eq!(bases.error.as_deref(), Some("No answer."));
    assert_eq!(bases.list.as_deref(), Some(&list));

    // Opening the form again starts over.
    session.act(WorktreeIntent::LoadBases);
    assert_eq!(session.screen().bases.list, None);
    assert_eq!(session.screen().bases.error, None);
}

/// Electron `useWorktreeStatuses`.
#[test]
fn opening_the_menu_fetches_at_most_once_a_minute() {
    let mut session = WorktreeLifecycle::default();
    let mut wants = |session: &mut WorktreeLifecycle, fetch| {
        let ask = WorktreePullRequestsRequest::default();
        session.act(WorktreeIntent::LoadReports(ask, fetch));
        std::mem::take(&mut session.fetch_wanted)
    };
    assert!(!wants(&mut session, Fetch::No));
    assert!(wants(&mut session, Fetch::IfOld));
    assert!(session.screen().fetching && !session.working());
    let offline = std::io::Error::other("no network");
    session.accept_fetch(Err(offline.into()));
    assert!(!session.screen().fetching && session.screen().fetch_failed);
    assert!(
        wants(&mut session, Fetch::IfOld),
        "a failed one is no fetch"
    );
    session.accept_fetch(Ok(()));
    assert!(!session.screen().fetch_failed);
    assert!(!wants(&mut session, Fetch::IfOld));
    assert!(wants(&mut session, Fetch::Now), "Retry always asks");
    session.fetched = Instant::now().checked_sub(FETCH_FRESH * 2);
    assert!(wants(&mut session, Fetch::IfOld));
    // A folder without a repository has nothing to fetch.
    let gone = DocumentConnectionIssue::Remote(RpcError {
        code: RpcErrorCode::Gone,
        message: String::new(),
    });
    session.accept_fetch(Err(gone.into()));
    assert!(!session.screen().fetch_failed);
}

fn on(primary: &str, linked: &str) -> Checkouts {
    let place = |path: &str, branch: &str| CheckoutPlace {
        path: path.into(),
        branch: Some(branch.into()),
    };
    Checkouts {
        primary: Some(place("/work", primary)),
        linked: vec![place("/work/.cate/worktrees/feature", linked)],
        ..Checkouts::default()
    }
}

/// Legacy "merges the worktree's branch into base after asking": the
/// confirmation names both short branches and carries the exact observed
/// branch tips and checkout the runtime checks.
#[test]
fn a_merge_confirmation_carries_the_observed_branches() {
    let (document, id, _) = fixture();
    let base = FilePath::Utf8("refs/remotes/origin/main".into());
    let confirm = |checkouts: &Checkouts, primary: &BranchInventory| {
        let linked = inventory("feature", LINKED_TIP);
        let base = Some(&base);
        merge_confirmation(
            &document,
            &id,
            selection(),
            base,
            checkouts,
            primary,
            &linked,
        )
        .unwrap()
    };
    let request = |switch| Confirmed::Merge {
        id: id.clone(),
        request: MergeWorktreeRequest {
            source_checkout: selection(),
            source: branch("feature", LINKED_TIP),
            destination: branch("main", PRIMARY_TIP),
            switch,
        },
    };
    let here = confirm(&on("main", "feature"), &inventory("main", PRIMARY_TIP));
    assert_eq!(here.message, "Merge feature into main?");
    assert_eq!(here.detail, "Merges the work in “Feature A” into main.");
    assert_eq!(here.confirm, "Merge");
    assert_eq!(here.action, request(false));

    // The main checkout is on other work.
    let mut other = inventory("rootwork", LINKED_TIP);
    other.branches.push(branch("main", PRIMARY_TIP));
    let switches = confirm(&on("rootwork", "feature"), &other);
    assert!(
        switches.detail.ends_with(
            "No checkout is on main, so the main checkout will switch to it from rootwork."
        ),
        "{}",
        switches.detail
    );
    assert_eq!(switches.action, request(true));
    // Another checkout is on main, and only origin has main yet.
    let mut held = on("rootwork", "feature");
    held.linked.push(CheckoutPlace {
        path: "/elsewhere".into(),
        branch: Some("main".into()),
    });
    assert_eq!(confirm(&held, &other).action, request(false));
    let last = other.branches.last_mut().unwrap();
    last.name = base.clone();
    last.remote = true;
    let remote = confirm(&on("rootwork", "feature"), &other);
    assert_eq!(remote.action, request(true));
}

#[test]
fn a_merge_needs_a_base_and_another_branch() {
    let (document, id, _) = fixture();
    let main = FilePath::Utf8("refs/heads/main".into());
    let refused = |base, linked: &BranchInventory| {
        let (places, primary) = (on("main", "feature"), inventory("main", PRIMARY_TIP));
        merge_confirmation(&document, &id, selection(), base, &places, &primary, linked)
            .unwrap_err()
    };
    let mut detached = inventory("feature", LINKED_TIP);
    detached.current = None;
    for error in [
        refused(Some(&main), &detached),
        refused(None, &inventory("feature", LINKED_TIP)),
    ] {
        assert!(error.starts_with("Could not resolve the base branch"));
    }
    let same = refused(Some(&main), &inventory("main", PRIMARY_TIP));
    assert_eq!(same, "Could not merge main: it is the base branch.");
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
    let confirm = |document: &Document, worktrees: &[WorktreeId], checkout, close| {
        discard_confirmation(document, worktrees, vec![checkout], close).unwrap()
    };
    let shown = confirm(
        &document,
        std::slice::from_ref(&id),
        Checkout::Known(clean.clone(), 0),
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
                discard: BTreeMap::new(),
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
    add("terminal", PanelKind::Terminal, Some(&id));
    add("editor", PanelKind::Editor, Some(&id));
    add("elsewhere", PanelKind::Terminal, None);
    let summary = CheckoutSummary {
        untracked: 1,
        unshared: 3,
        ..clean
    };
    // The merged pull request has one of them.
    let lost = summary.commits_lost(Some(&WorktreePullRequest {
        path: FilePath::Utf8("/work/.cate/worktrees/feature".into()),
        number: 7,
        state: cate_protocol::repository_rpc::PullRequestState::Merged,
        draft: false,
        url: "https://github.com/o/r/pull/7".into(),
        checks: None,
        ahead: Some(2),
    }));
    let dirty = Checkout::Known(summary, lost);
    assert_eq!(
        confirm(&document, std::slice::from_ref(&id), dirty.clone(), true).detail,
        "This deletes the parallel branch and everything in it.\n\
         Its 2 open panels will be closed.\n\
         WARNING: uncommitted changes here will be lost.\n\
         WARNING: 2 unpublished commits will be lost."
    );
    assert!(
        confirm(&document, std::slice::from_ref(&id), dirty, false)
            .detail
            .contains("Its 2 open panels will move to the primary checkout.")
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
        &[id.clone(), other],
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
    assert!(discard_confirmation(&document, &[], Vec::new(), true).is_err());
}

/// One operation at a time: a request while another runs or while a
/// confirmation is open is dropped; Cancel and Confirm answer only the
/// confirmation shown.
#[test]
fn requests_wait_for_the_running_operation_and_the_open_confirmation() {
    let (document, id, _) = fixture();
    let confirmation = || {
        let checkouts = vec![Checkout::Missing];
        Arc::new(
            discard_confirmation(&document, std::slice::from_ref(&id), checkouts, true).unwrap(),
        )
    };
    let mut session = WorktreeLifecycle::default();
    session.act(WorktreeIntent::PrepareDiscard(vec![id.clone()]));
    assert!(session.working() && session.screen().discarding);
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
    assert!(!session.working());

    let stale = confirmation();
    session.act(WorktreeIntent::Confirm(
        Arc::clone(&stale),
        CloseAnswers::new(),
    ));
    assert!(
        !session.working(),
        "only the shown confirmation is answered"
    );
    session.act(WorktreeIntent::Confirm(
        Arc::clone(&shown),
        CloseAnswers::new(),
    ));
    assert!(matches!(&session.job, Some(Job::Apply(applied, _)) if Arc::ptr_eq(applied, &shown)));
    assert!(session.screen().confirmation.is_none());

    session.job = None;
    session.screen.confirmation = Some(Arc::clone(&shown));
    session.act(WorktreeIntent::Cancel(shown));
    assert_eq!(session.screen(), &WorktreeLifecycleScreen::default());
    session.screen.error = Some("x".into());
    session.act(WorktreeIntent::DismissError);
    assert!(session.screen().error.is_none());
}
