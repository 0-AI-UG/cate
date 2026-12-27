//! Worktree lifecycle from the canvas Worktrees menu, ported from the
//! legacy `parallelWork` flows: create a worktree from a branch or a pull
//! request, publish, pull, update one from the base, and merge or discard
//! one after a confirmation. Merge and discard first read
//! the exact branches and checkout observations the runtime will check, and
//! the confirmation carries them, so the runtime refuses the request if
//! either side moved in between. Discard deletes the checkout and its branch
//! and closes its panels (legacy `discardWorktrees`); one confirmation names
//! everything that is lost.
//! The view asks; this session calls the runtime and keeps the busy row,
//! the confirmation and the last error.

use super::{
    background::Background, canvas::Losses, repository::attached_branch,
    terminal_file_link::worktree_selection, worker::admitted_epoch,
};
use cate_client::DocumentConnectionIssue;
use cate_client::folder_name;
use cate_desktop::{DocumentTransportError, LocalReconnectSession, RepositoryRequests};
use cate_model::{Document, EpochId, PanelId, WorktreeId};
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        self as rpc, Branch, BranchComparisonRequest, BranchInventory, CheckoutSummary, Checkouts,
        CheckoutsState, CheckoutsWatch, DiscardWorktreeRequest, FetchRemoteRequest,
        ForgetMissingWorktreesRequest, LinkedCheckout, MergeWorktreeRequest, MoveEditorOutcome,
        MoveEditorRequest, OpenPullRequest, PushBranchRequest, StartWorktreeRequest,
        SwitchBranchRequest, UpdateWorktreeOutcome, UpdateWorktreeRequest, WorktreeBases,
        WorktreeInventory, WorktreePullRequest, WorktreePullRequestReport,
        WorktreePullRequestsRequest, WorktreeReports, WorktreeRepositorySelection,
        WorktreeSummaryRequest,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Notify;

#[cfg(test)]
mod tests;

const RETRY_INTERVAL: Duration = Duration::from_secs(5);
/// How long the menu trusts what it fetched last.
const FETCH_FRESH: Duration = Duration::from_secs(60);

/// Whether a look at the checkouts asks the remote too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fetch {
    No,
    /// Unless that was done a moment ago.
    IfOld,
    Now,
}

/// What the Worktrees menu asks of the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WorktreeIntent {
    /// Read what a worktree can start from.
    LoadBases,
    /// Read the status and pull request of every checkout. A fetch goes on
    /// beside it.
    LoadReports(WorktreePullRequestsRequest, Fetch),
    Create(StartWorktreeRequest),
    /// Push the checkout's branch to origin; `None` is the primary checkout.
    Publish(Option<WorktreeId>),
    CreatePullRequest(Option<WorktreeId>),
    /// Take what the branch's upstream has.
    Pull(Option<WorktreeId>),
    /// Show what the branch adds to its base, under this title.
    Review(Option<WorktreeId>, String),
    /// Bring the base into a checkout (`None` is the primary); conflicts
    /// stay there.
    Update(Option<WorktreeId>),
    /// Switch the primary checkout back to the base branch, up to date.
    CheckoutBase,
    PrepareMerge(WorktreeId),
    /// With what the panels of each worktree would lose.
    PrepareDiscard(Vec<(WorktreeId, Losses)>),
    /// Drop the entries of worktrees Git no longer lists.
    ForgetMissing(ForgetMissingWorktreesRequest),
    Initialize,
    /// Show an Editor's file in another checkout, from its tab.
    MoveEditor(MoveEditorRequest),
    Confirm(Arc<WorktreeConfirmation>),
    Cancel(Arc<WorktreeConfirmation>),
    ShowError(String),
    DismissError,
}

/// The row a slow operation runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WorktreeBusy {
    Creating,
    /// The repository itself, not one checkout.
    Repository,
    Primary,
    Worktree(WorktreeId),
}

/// What the menu shows of the session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct WorktreeLifecycleScreen {
    pub busy: Option<WorktreeBusy>,
    /// Nothing is known of the checkouts yet, and their status is asked for.
    pub loading: bool,
    /// Worktrees are about to go, from the question on.
    pub discarding: bool,
    pub fetching: bool,
    /// The remote did not answer the last fetch.
    pub fetch_failed: bool,
    /// How many fetches were answered: one may be over before the menu has
    /// seen it run.
    pub fetches: u64,
    pub error: Option<String>,
    pub confirmation: Option<Arc<WorktreeConfirmation>>,
    pub bases: BasesScreen,
    /// How many worktrees were created, so that the form knows it is done.
    pub created: u64,
    pub reports: Arc<Reports>,
    /// The checkouts Git lists now, also those made outside Cate.
    pub checkouts: Arc<Checkouts>,
    /// The page of the last pull request created, and how many there were.
    pub pull_request: Option<(u64, String)>,
    /// The last Editor that did not move, and how many there were.
    pub kept_editor: Option<(u64, KeptEditor)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KeptEditor {
    pub request: MoveEditorRequest,
    /// Absent when only its unsaved edits held it back.
    pub error: Option<String>,
}

/// What is known of the checkouts, by path; `None` is the primary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Reports {
    pub summaries: BTreeMap<Option<String>, CheckoutSummary>,
    /// The primary is listed under its path here.
    pub pull_requests: BTreeMap<String, WorktreePullRequest>,
    /// The checkouts GitHub could not be asked about.
    pub unknown: BTreeSet<String>,
    /// The folder is known not to be a Git repository.
    pub plain_folder: bool,
}

impl Reports {
    fn summarize(&mut self, reports: WorktreeReports) {
        self.plain_folder = !reports.repository_present;
        self.summaries = reports
            .checkouts
            .into_iter()
            .filter_map(|report| match report.path {
                None => Some((None, report.summary)),
                Some(FilePath::Utf8(path)) => Some((Some(path), report.summary)),
                Some(_) => None,
            })
            .collect();
    }

    fn find_pull_requests(&mut self, report: WorktreePullRequestReport) {
        let unknown = report.unknown.into_iter();
        self.unknown = unknown
            .filter_map(|path| match path {
                FilePath::Utf8(path) => Some(path),
                _ => None,
            })
            .collect();
        self.pull_requests = report
            .found
            .into_iter()
            .filter_map(|found| match &found.path {
                FilePath::Utf8(path) => Some((path.clone(), found)),
                _ => None,
            })
            .collect();
    }
}

/// What a new worktree can start from, as far as it is known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct BasesScreen {
    pub list: Option<Arc<WorktreeBases>>,
    pub pull_requests: Arc<Vec<OpenPullRequest>>,
    /// GitHub can answer long after the branches are known.
    pub loading: bool,
    pub error: Option<String>,
}

/// A checkout's branch against its base, for the repository view.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct BranchReview {
    pub title: String,
    pub checkout: Option<WorktreeRepositorySelection>,
    pub comparison: BranchComparisonRequest,
}

/// A prepared merge or discard waiting for the person's answer.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct WorktreeConfirmation {
    pub message: String,
    pub detail: String,
    /// The confirm button's label.
    pub confirm: &'static str,
    action: Confirmed,
}

#[derive(Debug, PartialEq, Eq)]
enum Confirmed {
    Merge {
        id: WorktreeId,
        request: MergeWorktreeRequest,
    },
    Discard(Vec<Discard>),
}

#[derive(Debug, PartialEq, Eq)]
struct Discard {
    label: String,
    branch: Option<String>,
    request: DiscardWorktreeRequest,
}

/// What the runtime says of a checkout to discard.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Checkout {
    /// With the commits that go with it.
    Known(CheckoutSummary, u32),
    Missing,
    Unknown,
}

#[derive(Debug)]
enum Job {
    Create(StartWorktreeRequest),
    Publish(Option<WorktreeId>),
    CreatePullRequest(Option<WorktreeId>),
    Pull(Option<WorktreeId>),
    Review(Option<WorktreeId>, String),
    Update(Option<WorktreeId>),
    CheckoutBase,
    PrepareMerge(WorktreeId),
    PrepareDiscard(Vec<(WorktreeId, Losses)>),
    ForgetMissing(ForgetMissingWorktreesRequest),
    Initialize,
    Apply(Arc<WorktreeConfirmation>),
}

#[derive(Default)]
pub(super) struct WorktreeLifecycle {
    screen: WorktreeLifecycleScreen,
    job: Option<Job>,
    bases_wanted: bool,
    branches: Background<Result<WorktreeBases, String>>,
    pull_requests: Background<Result<Vec<OpenPullRequest>, String>>,
    fetch_wanted: bool,
    fetch: Background<Result<(), DocumentTransportError>>,
    fetched: Option<Instant>,
    review: Option<BranchReview>,
    reports_wanted: Option<WorktreePullRequestsRequest>,
    editor_moves: VecDeque<MoveEditorRequest>,
    running: Background<Done>,
    running_job: bool,
    watch: CheckoutWatch,
}

#[derive(Default)]
struct CheckoutWatch {
    epoch: Option<EpochId>,
    cursor: Option<String>,
    work: Background<Option<CheckoutsState>>,
}

/// The short name of a full branch ref (`refs/heads/main` is `main`).
fn short_branch(branch: &Branch) -> String {
    short_name(&branch.name)
}

fn short_name(name: &FilePath) -> String {
    let name = match name {
        FilePath::Utf8(name) => name.as_str(),
        _ => return "the branch".into(),
    };
    name.strip_prefix("refs/heads/").unwrap_or(name).to_owned()
}

/// Its label, else `branch`, else its folder (Electron `worktreeLabel`).
fn worktree_label(document: &Document, id: &WorktreeId, branch: Option<String>) -> String {
    let Some(worktree) = document.worktrees.get(id) else {
        return id.as_str().to_owned();
    };
    worktree
        .label
        .clone()
        .filter(|label| !label.is_empty())
        .or(branch)
        .unwrap_or_else(|| folder_name(&worktree.path))
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

const NO_BASE: &str = "Could not resolve the base branch. The worktree must be on a branch, and the repository needs a main branch.";

/// The local branch of `base`, the full name of the branch work starts from.
/// One only `origin` has carries its commit there.
fn local_base(base: &FilePath, inventory: &BranchInventory) -> Option<Branch> {
    let FilePath::Utf8(name) = base else {
        return None;
    };
    let short = name
        .strip_prefix("refs/remotes/origin/")
        .or_else(|| name.strip_prefix("refs/heads/"))?;
    let local = FilePath::Utf8(format!("refs/heads/{short}"));
    let named = |name: &FilePath| {
        inventory
            .branches
            .iter()
            .find(|branch| branch.name == *name)
    };
    named(&local).or_else(|| named(base)).map(|branch| Branch {
        name: local.clone(),
        commit: branch.commit.clone(),
        remote: false,
    })
}

/// The merge of worktree `id`'s attached branch into `base`, as observed in
/// both inventories. It runs in the one of `checkouts` that is on the base.
fn merge_confirmation(
    document: &Document,
    id: &WorktreeId,
    checkout: WorktreeRepositorySelection,
    base: Option<&FilePath>,
    checkouts: &Checkouts,
    primary: &BranchInventory,
    linked: &BranchInventory,
) -> Result<WorktreeConfirmation, String> {
    let destination = base.and_then(|base| local_base(base, primary));
    let (Some(destination), Some(source)) = (destination, attached_branch(linked)) else {
        return Err(NO_BASE.into());
    };
    let into = short_branch(&destination);
    let current = checkouts
        .primary
        .as_ref()
        .and_then(|place| place.branch.as_deref());
    let mut places = checkouts.primary.iter().chain(&checkouts.linked);
    let switch = !places.any(|place| place.branch.as_deref() == Some(&into));
    let request = MergeWorktreeRequest {
        source_checkout: checkout,
        source: source.clone(),
        destination,
        switch,
    };
    if !request.valid() {
        return Err(format!("Could not merge {into}: it is the base branch."));
    }
    let mut detail = format!(
        "Merges the work in “{}” into {into}.",
        worktree_label(document, id, Some(short_branch(source)))
    );
    if switch {
        let from = current.map_or_else(String::new, |current| format!(" from {current}"));
        detail.push_str(&format!(
            "\n\nNo checkout is on {into}, so the main checkout will switch to it{from}."
        ));
    }
    Ok(WorktreeConfirmation {
        message: format!("Merge {} into {into}?", short_branch(source)),
        detail,
        confirm: "Merge",
        action: Confirmed::Merge {
            id: id.clone(),
            request,
        },
    })
}

/// The panels bound to worktree `id`.
fn bound_panels<'a>(
    document: &'a Document,
    id: &'a WorktreeId,
) -> impl Iterator<Item = &'a PanelId> {
    document
        .panels
        .iter()
        .filter(move |(_, panel)| panel.worktree.as_ref() == Some(id))
        .map(|(panel, _)| panel)
}

/// The checkout of worktree `id` among those Git lists.
async fn read_checkout(
    client: &RepositoryRequests,
    document: &Document,
    inventory: &WorktreeInventory,
    id: &WorktreeId,
    discarding: &[FilePath],
) -> Checkout {
    if let Some(selection) = worktree_selection(document, inventory, id) {
        let Ok(summary) = read_summary(client, selection, discarding).await else {
            return Checkout::Unknown;
        };
        let record = document.worktrees.get(id);
        let pull = match record.filter(|_| summary.unshared > 0) {
            Some(record) => pull_request(client, record).await,
            None => None,
        };
        let lost = summary.commits_lost(pull.as_ref());
        return Checkout::Known(summary, lost);
    }
    let record = document.worktrees.get(id);
    let missing = inventory.linked.iter().any(|linked| {
        matches!((&linked.checkout, record),
            (LinkedCheckout::Missing { path: FilePath::Utf8(path) }, Some(record))
                if *path == record.path)
    });
    if missing {
        Checkout::Missing
    } else {
        Checkout::Unknown
    }
}

/// The pull request of one checkout, as far as GitHub answers.
async fn pull_request(
    client: &RepositoryRequests,
    record: &cate_model::Worktree,
) -> Option<WorktreePullRequest> {
    let request = WorktreePullRequestsRequest {
        numbers: record
            .pr_number
            .map(|number| (record.path.clone(), number))
            .into_iter()
            .collect(),
        only: Some([record.path.clone()].into()),
    };
    let report = client.call::<rpc::WorktreePullRequests>(&request).await;
    report.ok()?.found.pop()
}

/// What discarding a worktree loses, one line each (legacy `warning`).
/// Commits count when no other branch, remote branch, tag or merged pull
/// request has them.
fn warnings(
    document: &Document,
    id: &WorktreeId,
    checkout: &Checkout,
    lost: Option<&str>,
) -> Vec<String> {
    let bound = bound_panels(document, id).count();
    let mut lines = Vec::new();
    if bound > 0 {
        let panels = plural(bound, "open panel", "open panels");
        lines.push(format!("Its {panels} will be closed."));
    }
    if matches!(checkout, Checkout::Known(summary, _) if summary.dirty()) {
        lines.push("WARNING: uncommitted changes here will be lost.".into());
    }
    if let Some(lost) = lost {
        lines.push(format!("WARNING: {lost} will be lost."));
    }
    match checkout {
        Checkout::Known(_, lost) if *lost > 0 => lines.push(format!(
            "WARNING: {} will be lost.",
            plural(
                *lost as usize,
                "unpublished commit",
                "unpublished commits"
            )
        )),
        Checkout::Known(..) => {}
        Checkout::Missing => lines.push(
            "The worktree folder is missing. Its saved entry will be cleaned up.".into(),
        ),
        Checkout::Unknown => lines.push(
            "WARNING: Git status could not be read. Removing this worktree may lose uncommitted changes and unpublished commits. If Git no longer recognises it, Cate will remove its saved entry and keep any remaining files.".into(),
        ),
    }
    lines
}

/// One confirmation for every one of `worktrees`, whose `checkouts` were
/// read in the same order.
fn discard_confirmation(
    document: &Document,
    worktrees: Vec<(WorktreeId, Losses)>,
    checkouts: Vec<Checkout>,
) -> Result<WorktreeConfirmation, String> {
    let mut entries = Vec::new();
    let mut lost = Vec::new();
    for ((id, panels), checkout) in worktrees.into_iter().zip(checkouts) {
        let work = panels.lost.as_deref();
        lost.push(warnings(document, &id, &checkout, work));
        let shown = match checkout {
            Checkout::Known(summary, _) => Some(summary),
            Checkout::Missing | Checkout::Unknown => None,
        };
        let branch = shown
            .as_ref()
            .and_then(|summary| summary.branch.as_ref())
            .map(short_name);
        entries.push(Discard {
            label: worktree_label(document, &id, branch.clone()),
            branch,
            request: DiscardWorktreeRequest {
                worktree: id,
                shown,
                discard: panels.discard,
            },
        });
    }
    let (message, detail) = match (entries.as_slice(), lost.as_slice()) {
        ([only], [lost]) => {
            let mut lines = vec!["This deletes the parallel branch and everything in it.".into()];
            lines.extend(lost.iter().cloned());
            (format!("Discard “{}”?", only.label), lines.join("\n"))
        }
        ([], _) => return Err("Select a worktree to discard.".into()),
        _ => {
            let mut parts = vec![
                "This deletes their checkouts and branches and closes their panels.".to_owned(),
            ];
            parts.extend(entries.iter().zip(&lost).map(|(entry, lost)| {
                let mut lines = vec![format!("“{}”", entry.label)];
                lines.extend(lost.iter().cloned());
                lines.join("\n")
            }));
            (
                format!("Delete {} worktrees?", entries.len()),
                parts.join("\n\n"),
            )
        }
    };
    Ok(WorktreeConfirmation {
        message,
        detail,
        confirm: "Discard",
        action: Confirmed::Discard(entries),
    })
}

async fn prepare_discard(
    client: &RepositoryRequests,
    document: &Document,
    checkouts: &Checkouts,
    worktrees: Vec<(WorktreeId, Losses)>,
) -> Result<WorktreeConfirmation, String> {
    // A commit on two of them is lost only when both go. A branch that changes
    // while this reads makes the runtime refuse the discard.
    let discarding: Vec<_> = worktrees
        .iter()
        .filter_map(|(id, _)| {
            let path = &document.worktrees.get(id)?.path;
            let place = checkouts.linked.iter().find(|place| place.path == *path)?;
            let branch = place.branch.as_ref()?;
            Some(FilePath::Utf8(format!("refs/heads/{branch}")))
        })
        .collect();
    let inventory = client
        .call::<rpc::Worktrees>(&())
        .await
        .map_err(|error| failed("Reading the worktrees", &error))?;
    let mut read = Vec::new();
    for (id, _) in &worktrees {
        read.push(read_checkout(client, document, &inventory, id, &discarding).await);
    }
    discard_confirmation(document, worktrees, read)
}

/// Why the runtime refused, in its own words, so that a person can read it.
fn reason(error: &DocumentTransportError) -> String {
    match error {
        DocumentTransportError::Controller(DocumentConnectionIssue::Remote(refused)) => {
            refused.message.clone()
        }
        error => error.to_string(),
    }
}

fn failed(what: &str, error: &DocumentTransportError) -> String {
    format!("{what} failed. {error}")
}

impl WorktreeLifecycle {
    pub fn screen(&self) -> &WorktreeLifecycleScreen {
        &self.screen
    }

    /// Whether `confirmation` is the one shown, not an older equal one.
    fn shows(&self, confirmation: &Arc<WorktreeConfirmation>) -> bool {
        self.screen
            .confirmation
            .as_ref()
            .is_some_and(|shown| Arc::ptr_eq(shown, confirmation))
    }

    /// Takes a request. A new operation waits for the running one and for
    /// any open confirmation to be answered.
    pub fn act(&mut self, intent: WorktreeIntent) {
        let idle = !self.working() && self.screen.confirmation.is_none();
        let (job, busy) = match intent {
            WorktreeIntent::DismissError => {
                self.screen.error = None;
                return;
            }
            WorktreeIntent::ShowError(error) => {
                self.screen.error = Some(error);
                return;
            }
            WorktreeIntent::LoadReports(request, fetch) => {
                self.reports_wanted = Some(request);
                let known = &self.screen.reports;
                self.screen.loading = known.summaries.is_empty() && !known.plain_folder;
                let old = |at: Instant| at.elapsed() > FETCH_FRESH;
                self.fetch_wanted |= match fetch {
                    Fetch::No => false,
                    Fetch::IfOld => self.fetched.is_none_or(old),
                    Fetch::Now => true,
                } && !self.fetch.running();
                self.screen.fetching |= self.fetch_wanted;
                return;
            }
            // A tab does not wait for the menu's confirmations.
            WorktreeIntent::MoveEditor(request) => {
                self.editor_moves.push_back(request);
                return;
            }
            WorktreeIntent::LoadBases => {
                self.bases_wanted = true;
                self.screen.bases = BasesScreen {
                    loading: true,
                    ..BasesScreen::default()
                };
                return;
            }
            WorktreeIntent::Cancel(confirmation) => {
                if self.shows(&confirmation) {
                    self.screen.confirmation = None;
                    self.screen.busy = None;
                    self.screen.discarding = false;
                }
                return;
            }
            WorktreeIntent::Confirm(confirmation) => {
                if self.working() || !self.shows(&confirmation) {
                    return;
                }
                self.screen.confirmation = None;
                let busy = match &confirmation.action {
                    Confirmed::Merge { id, .. } => Some(WorktreeBusy::Worktree(id.clone())),
                    Confirmed::Discard(entries) => entries
                        .first()
                        .map(|entry| WorktreeBusy::Worktree(entry.request.worktree.clone())),
                };
                (Job::Apply(confirmation), busy)
            }
            _ if !idle => return,
            WorktreeIntent::Create(request) => (Job::Create(request), Some(WorktreeBusy::Creating)),
            WorktreeIntent::Publish(id) => {
                let busy = busy_checkout(&id);
                (Job::Publish(id), Some(busy))
            }
            WorktreeIntent::CreatePullRequest(id) => {
                let busy = busy_checkout(&id);
                (Job::CreatePullRequest(id), Some(busy))
            }
            WorktreeIntent::Pull(id) => {
                let busy = busy_checkout(&id);
                (Job::Pull(id), Some(busy))
            }
            WorktreeIntent::Review(id, title) => {
                let busy = busy_checkout(&id);
                (Job::Review(id, title), Some(busy))
            }
            WorktreeIntent::CheckoutBase => (Job::CheckoutBase, Some(WorktreeBusy::Primary)),
            WorktreeIntent::Update(id) => {
                let busy = busy_checkout(&id);
                (Job::Update(id), Some(busy))
            }
            WorktreeIntent::PrepareMerge(id) => (
                Job::PrepareMerge(id.clone()),
                Some(WorktreeBusy::Worktree(id)),
            ),
            WorktreeIntent::PrepareDiscard(worktrees) => {
                let first = worktrees.first().map(|(id, _)| id.clone());
                self.screen.discarding = true;
                (
                    Job::PrepareDiscard(worktrees),
                    first.map(WorktreeBusy::Worktree),
                )
            }
            WorktreeIntent::ForgetMissing(request) => {
                (Job::ForgetMissing(request), Some(WorktreeBusy::Repository))
            }
            WorktreeIntent::Initialize => (Job::Initialize, Some(WorktreeBusy::Repository)),
        };
        self.screen.error = None;
        self.screen.busy = busy;
        self.job = Some(job);
    }

    /// Takes what arrived about the checkouts, and asks what is wanted.
    pub fn reconcile(&mut self, client: &mut LocalReconnectSession) {
        if let Some(reports) = client.take_worktree_summaries() {
            self.screen.loading = false;
            if let Ok(reports) = reports {
                Arc::make_mut(&mut self.screen.reports).summarize(reports);
            }
        }
        if let Some(report) = client.take_worktree_pull_requests() {
            Arc::make_mut(&mut self.screen.reports).find_pull_requests(report);
        }
        if let Some(request) = &self.reports_wanted
            && client.request_worktree_reports(request)
        {
            self.reports_wanted = None;
        }
    }

    /// The bases of the form and the fetch of the list, which block nothing.
    fn drive_reads(&mut self, client: &LocalReconnectSession, ended: &Arc<Notify>) {
        if std::mem::take(&mut self.bases_wanted) {
            let requests = client.repository_requests();
            self.branches.start(ended, async move {
                let answer = requests.call::<rpc::ReadWorktreeBases>(&()).await;
                answer.map_err(|error| error.to_string())
            });
            let requests = client.repository_requests();
            self.pull_requests.start(ended, async move {
                let answer = requests.call::<rpc::OpenPullRequests>(&()).await;
                answer.map_err(|error| error.to_string())
            });
        }
        if let Some(answer) = self.branches.take() {
            self.accept_branches(answer);
        }
        if let Some(answer) = self.pull_requests.take() {
            self.accept_pull_requests(answer);
        }
        if std::mem::take(&mut self.fetch_wanted) {
            let requests = client.repository_requests();
            self.fetch.start(ended, async move {
                let request = FetchRemoteRequest { remote: None };
                requests.call::<rpc::FetchRemote>(&request).await
            });
        }
        if let Some(answer) = self.fetch.take() {
            self.accept_fetch(answer);
        }
    }

    fn accept_branches(&mut self, answer: Result<WorktreeBases, String>) {
        match answer {
            Ok(list) => self.screen.bases.list = Some(Arc::new(list)),
            Err(error) => self.screen.bases.error = Some(error),
        }
        self.screen.bases.loading = self.pull_requests.running();
    }

    fn accept_pull_requests(&mut self, answer: Result<Vec<OpenPullRequest>, String>) {
        let bases = &mut self.screen.bases;
        match answer {
            Ok(list) => bases.pull_requests = Arc::new(list),
            Err(error) => bases.error = Some(error),
        }
        bases.loading = self.branches.running();
    }

    fn accept_fetch(&mut self, answer: Result<(), DocumentTransportError>) {
        self.screen.fetching = false;
        self.screen.fetches += 1;
        self.screen.fetch_failed = match answer {
            Ok(()) => {
                self.fetched = Some(Instant::now());
                false
            }
            // Nothing to fetch for: no trust, or no repository.
            Err(DocumentTransportError::Controller(DocumentConnectionIssue::Remote(
                RpcError {
                    code: RpcErrorCode::Unauthorized | RpcErrorCode::Gone,
                    ..
                },
            ))) => false,
            Err(_) => true,
        };
    }

    /// The comparison the repository view is to show, once.
    pub fn take_review(&mut self) -> Option<BranchReview> {
        self.review.take()
    }

    /// Takes what finished and starts what is queued. It runs beside the
    /// workspace's other work; `ended` wakes the worker for the next call.
    /// Answers whether a Git operation ended, also one that was refused.
    pub fn drive(&mut self, client: &LocalReconnectSession, ended: &Arc<Notify>) -> bool {
        self.drive_reads(client, ended);
        let mut changed = false;
        match self.running.take() {
            Some(Done::Moved(request, error)) => {
                let count = self.screen.kept_editor.as_ref().map_or(0, |kept| kept.0);
                self.screen.kept_editor = Some((count + 1, KeptEditor { request, error }));
            }
            Some(Done::Job(outcome)) => {
                changed = !matches!(outcome, Ok(JobResult::Confirm(_)));
                self.finish(outcome);
            }
            Some(Done::Quiet) | None => {}
        }
        if self.running.running() {
            return changed;
        }
        let requests = client.repository_requests();
        if let Some(request) = self.editor_moves.pop_front() {
            self.running.start(ended, async move {
                let error = match requests.call::<rpc::MoveEditor>(&request).await {
                    Ok(MoveEditorOutcome::Moved) => return Done::Quiet,
                    Ok(MoveEditorOutcome::Unsaved) => None,
                    Err(error) => Some(error.to_string()),
                };
                Done::Moved(request, error)
            });
            return changed;
        }
        let Some(job) = self.job.take() else {
            return changed;
        };
        let document = client
            .session()
            .core()
            .projection()
            .map(|projection| projection.confirmed().document.clone());
        let checkouts = Arc::clone(&self.screen.checkouts);
        self.running_job = true;
        self.running.start(ended, async move {
            Done::Job(match document {
                None => Err("The workspace document is not loaded yet.".to_owned()),
                Some(document) => run(&requests, &document, &checkouts, job).await,
            })
        });
        changed
    }

    /// Follows the checkouts Git lists. Answers whether they changed.
    pub fn watch(&mut self, client: &LocalReconnectSession, ended: &Arc<Notify>) -> bool {
        let epoch = admitted_epoch(client);
        if self.watch.epoch.as_ref() != epoch {
            self.watch = CheckoutWatch {
                epoch: epoch.cloned(),
                ..CheckoutWatch::default()
            };
        }
        if self.watch.epoch.is_none() {
            return false;
        }
        let mut changed = false;
        if let Some(Some(state)) = self.watch.work.take() {
            self.watch.cursor = Some(state.cursor);
            if *self.screen.checkouts != state.checkouts {
                self.screen.checkouts = Arc::new(state.checkouts);
                changed = true;
            }
        }
        if !self.watch.work.running() {
            let requests = client.repository_requests();
            let after = self.watch.cursor.clone();
            self.watch.work.start(ended, async move {
                let request = CheckoutsWatch { after };
                match requests.call::<rpc::WatchCheckouts>(&request).await {
                    Ok(state) => Some(state),
                    Err(_) => {
                        tokio::time::sleep(RETRY_INTERVAL).await;
                        None
                    }
                }
            });
        }
        changed
    }

    /// Whether a Git operation of this menu is under way.
    pub fn working(&self) -> bool {
        self.job.is_some() || self.running_job
    }

    fn finish(&mut self, outcome: Result<JobResult, String>) {
        self.running_job = false;
        let outcome = outcome.and_then(|result| match result {
            JobResult::Done => Ok(()),
            JobResult::Created(warning) => {
                self.screen.created += 1;
                warning.map_or(Ok(()), Err)
            }
            JobResult::PullRequest(url) => {
                let shown = self.screen.pull_request.as_ref();
                let count = shown.map_or(0, |(count, _)| *count);
                self.screen.pull_request = Some((count + 1, url));
                Ok(())
            }
            JobResult::Review(review) => {
                self.review = Some(*review);
                Ok(())
            }
            JobResult::Confirm(confirmation) => {
                self.screen.confirmation = Some(Arc::new(*confirmation));
                Ok(())
            }
        });
        // The row stays busy only while its confirmation is open.
        if self.screen.confirmation.is_none() {
            self.screen.busy = None;
            self.screen.discarding = false;
        }
        self.screen.error = outcome.err();
    }
}

/// What a request left for the screen.
enum Done {
    Quiet,
    Moved(MoveEditorRequest, Option<String>),
    Job(Result<JobResult, String>),
}

enum JobResult {
    Done,
    Created(Option<String>),
    PullRequest(String),
    Review(Box<BranchReview>),
    Confirm(Box<WorktreeConfirmation>),
}

async fn run(
    client: &RepositoryRequests,
    document: &Document,
    checkouts: &Checkouts,
    job: Job,
) -> Result<JobResult, String> {
    match job {
        Job::Create(request) => create(client, &request).await.map(JobResult::Created),
        Job::Publish(id) => publish(client, document, id.as_ref()).await.map(done),
        Job::CreatePullRequest(id) => create_pull_request(client, document, id.as_ref())
            .await
            .map(JobResult::PullRequest),
        Job::Pull(id) => pull(client, document, id.as_ref()).await.map(done),
        Job::Review(id, title) => review(client, document, id.as_ref(), title)
            .await
            .map(|review| JobResult::Review(Box::new(review))),
        Job::Update(id) => update(client, document, id.as_ref()).await.map(done),
        Job::CheckoutBase => checkout_base(client, document).await.map(done),
        Job::PrepareMerge(id) => prepare_merge(client, document, checkouts, &id)
            .await
            .map(|confirmation| JobResult::Confirm(Box::new(confirmation))),
        Job::PrepareDiscard(worktrees) => prepare_discard(client, document, checkouts, worktrees)
            .await
            .map(|confirmation| JobResult::Confirm(Box::new(confirmation))),
        Job::ForgetMissing(request) => forget_missing(client, &request).await.map(done),
        Job::Initialize => client
            .call::<rpc::InitializeRepository>(&())
            .await
            .map(done)
            .map_err(|error| format!("Couldn’t initialize git: {error}")),
        Job::Apply(confirmation) => apply(client, &confirmation).await.map(done),
    }
}

fn done((): ()) -> JobResult {
    JobResult::Done
}

/// Answers what a hook reported after the worktree was finished.
async fn create(
    client: &RepositoryRequests,
    request: &StartWorktreeRequest,
) -> Result<Option<String>, String> {
    client
        .call::<rpc::StartWorktree>(request)
        .await
        .map(|started| started.warning)
        .map_err(|error| failed("Creating the worktree", &error))
}

async fn selection(
    client: &RepositoryRequests,
    document: &Document,
    id: &WorktreeId,
) -> Result<WorktreeRepositorySelection, String> {
    let inventory = client
        .call::<rpc::Worktrees>(&())
        .await
        .map_err(|error| failed("Reading the worktrees", &error))?;
    worktree_selection(document, &inventory, id).ok_or_else(|| {
        format!(
            "Cate could not verify “{}”.",
            worktree_label(document, id, None)
        )
    })
}

fn busy_checkout(id: &Option<WorktreeId>) -> WorktreeBusy {
    id.clone()
        .map_or(WorktreeBusy::Primary, WorktreeBusy::Worktree)
}

/// The branch and commit checkout `id` is on now; `None` is the primary.
async fn displayed(
    client: &RepositoryRequests,
    document: &Document,
    id: Option<&WorktreeId>,
) -> Result<PushBranchRequest, String> {
    let checkout = match id {
        Some(id) => Some(selection(client, document, id).await?),
        None => None,
    };
    let inventory = match &checkout {
        Some(checkout) => client.call::<rpc::WorktreeBranches>(checkout).await,
        None => client.call::<rpc::Branches>(&()).await,
    }
    .map_err(|error| failed("Reading the branches", &error))?;
    let branch =
        attached_branch(&inventory).ok_or("This checkout is not on a branch with a commit.")?;
    Ok(PushBranchRequest {
        checkout,
        expected_head: branch.commit.clone(),
        expected_branch: branch.name.clone(),
    })
}

async fn publish(
    client: &RepositoryRequests,
    document: &Document,
    id: Option<&WorktreeId>,
) -> Result<(), String> {
    let request = displayed(client, document, id).await?;
    client
        .call::<rpc::PublishBranch>(&request)
        .await
        .map_err(|error| failed("Publish", &error))
}

/// Answers the page to open.
async fn create_pull_request(
    client: &RepositoryRequests,
    document: &Document,
    id: Option<&WorktreeId>,
) -> Result<String, String> {
    let request = displayed(client, document, id).await?;
    client
        .call::<rpc::CreatePullRequest>(&request)
        .await
        .map(|created| created.url)
        .map_err(|error| failed("Creating the pull request", &error))
}

async fn pull(
    client: &RepositoryRequests,
    document: &Document,
    id: Option<&WorktreeId>,
) -> Result<(), String> {
    let request = displayed(client, document, id).await?;
    client
        .call::<rpc::PullFastForward>(&request)
        .await
        .map_err(|error| failed("Pull", &error))
}

/// The branch of checkout `id` against the branch work starts from.
async fn review(
    client: &RepositoryRequests,
    document: &Document,
    id: Option<&WorktreeId>,
    title: String,
) -> Result<BranchReview, String> {
    let shown = displayed(client, document, id).await?;
    let inventory = client.call::<rpc::ReadWorktreeBases>(&()).await;
    let bases = inventory.map_err(|error| failed("Reading the branches", &error))?;
    let mut branches = bases.branches.branches.into_iter();
    let base = branches
        .find(|branch| bases.default.as_ref() == Some(&branch.name))
        .ok_or(NO_BASE)?;
    Ok(BranchReview {
        title,
        checkout: shown.checkout,
        comparison: BranchComparisonRequest {
            base: base.commit,
            target: shown.expected_head,
        },
    })
}

/// Drops the entries at once, as legacy `pruneWorktrees` and
/// `removeOrphanWorktree`. One refusal keeps them all.
async fn forget_missing(
    client: &RepositoryRequests,
    request: &ForgetMissingWorktreesRequest,
) -> Result<(), String> {
    client
        .call::<rpc::ForgetMissingWorktrees>(request)
        .await
        .map_err(|error| {
            let error = reason(&error);
            if request.worktree.is_none() {
                format!("Cleanup failed: {error}")
            } else {
                format!("Couldn’t remove this entry: {error}")
            }
        })
}

/// Merge the branch work starts from into checkout `id`, as `origin` has it
/// now. Without an answer from there what was fetched last has to do.
async fn update(
    client: &RepositoryRequests,
    document: &Document,
    id: Option<&WorktreeId>,
) -> Result<(), String> {
    let _ = client
        .call::<rpc::FetchRemote>(&FetchRemoteRequest { remote: None })
        .await;
    let checkout = match id {
        Some(id) => Some(selection(client, document, id).await?),
        None => None,
    };
    let base = match &checkout {
        Some(checkout) => read_summary(client, checkout.clone(), &[])
            .await
            .map_err(|error| failed("Reading the worktree", &error))?
            .base
            .map(|base| base.name),
        None => primary_summary(client).await?.base.map(|base| base.name),
    };
    let inventory = match &checkout {
        Some(checkout) => client.call::<rpc::WorktreeBranches>(checkout).await,
        None => client.call::<rpc::Branches>(&()).await,
    }
    .map_err(|error| failed("Reading the worktree branches", &error))?;
    let base = base.and_then(|base| {
        let mut branches = inventory.branches.iter();
        branches.find(|branch| branch.name == base)
    });
    let (Some(base), Some(branch)) = (base, attached_branch(&inventory)) else {
        return Err(NO_BASE.into());
    };
    let base_name = short_name(&base.name);
    let request = UpdateWorktreeRequest {
        checkout,
        base: base.clone(),
        linked: branch.clone(),
    };
    if !request.valid() {
        return Err(format!("Could not update from {base_name}."));
    }
    match client.call::<rpc::UpdateWorktree>(&request).await {
        Ok(UpdateWorktreeOutcome::Updated) => Ok(()),
        Ok(UpdateWorktreeOutcome::Conflicts) => Err(format!(
            "Conflicts updating from {base_name}. Open a terminal here to resolve them."
        )),
        Err(error) => Err(failed(&format!("Update from {base_name}"), &error)),
    }
}

/// How the primary checkout stands now.
async fn primary_summary(client: &RepositoryRequests) -> Result<CheckoutSummary, String> {
    let reports = client
        .call::<rpc::WorktreeSummaries>(&())
        .await
        .map_err(|error| failed("Reading the worktrees", &error))?;
    let mut checkouts = reports.checkouts.into_iter();
    let primary = checkouts.find(|report| report.path.is_none());
    primary
        .map(|report| report.summary)
        .ok_or_else(|| NO_BASE.into())
}

/// Switches the primary checkout to the local branch of the base and brings
/// that up to the base. Uncommitted changes stay where they are: with any,
/// nothing happens.
async fn checkout_base(client: &RepositoryRequests, document: &Document) -> Result<(), String> {
    let summary = primary_summary(client).await?;
    let Some(base) = summary.base.as_ref().map(|base| base.name.clone()) else {
        return Err(NO_BASE.into());
    };
    let FilePath::Utf8(full) = &base else {
        return Err(NO_BASE.into());
    };
    let remote = full.strip_prefix("refs/remotes/");
    let from = remote.unwrap_or_else(|| full.strip_prefix("refs/heads/").unwrap_or(full));
    if summary.dirty() {
        return Err(format!(
            "Commit or stash changes before checking out {from}."
        ));
    }
    let inventory = client
        .call::<rpc::Branches>(&())
        .await
        .map_err(|error| failed("Reading the branches", &error))?;
    let local = local_base(&base, &inventory).ok_or(NO_BASE)?;
    let named = |name: &FilePath| {
        inventory
            .branches
            .iter()
            .find(|branch| branch.name == *name)
    };
    // With only the remote's branch, switching to it makes the local one.
    let target = named(&local.name).or_else(|| named(&base)).ok_or(NO_BASE)?;
    client
        .call::<rpc::SwitchBranch>(&SwitchBranchRequest {
            checkout: None,
            target: target.clone(),
            expected_head: inventory.head.clone(),
            expected_branch: inventory.current.clone(),
        })
        .await
        .map_err(|error| failed(&format!("Checking out {from}"), &error))?;
    // A local base is what was just checked out.
    if remote.is_some() {
        update(client, document, None).await?;
    }
    Ok(())
}

/// How the checkout stands, by its own Git. The branches `discarding` go
/// together with it.
async fn read_summary(
    client: &RepositoryRequests,
    checkout: WorktreeRepositorySelection,
    discarding: &[FilePath],
) -> Result<CheckoutSummary, DocumentTransportError> {
    let request = WorktreeSummaryRequest {
        checkout,
        discarding: discarding.to_vec(),
    };
    client.call::<rpc::WorktreeSummary>(&request).await
}

async fn prepare_merge(
    client: &RepositoryRequests,
    document: &Document,
    checkouts: &Checkouts,
    id: &WorktreeId,
) -> Result<WorktreeConfirmation, String> {
    let checkout = selection(client, document, id).await?;
    let base = read_summary(client, checkout.clone(), &[])
        .await
        .map_err(|error| failed("Reading the worktree", &error))?
        .base;
    let primary = client
        .call::<rpc::Branches>(&())
        .await
        .map_err(|error| failed("Reading the branches", &error))?;
    let linked = client
        .call::<rpc::WorktreeBranches>(&checkout)
        .await
        .map_err(|error| failed("Reading the worktree branches", &error))?;
    let base = base.as_ref().map(|base| &base.name);
    merge_confirmation(document, id, checkout, base, checkouts, &primary, &linked)
}

async fn apply(
    client: &RepositoryRequests,
    confirmation: &WorktreeConfirmation,
) -> Result<(), String> {
    match &confirmation.action {
        Confirmed::Merge { request, .. } => client
            .call::<rpc::MergeWorktree>(request)
            .await
            .map_err(|error| {
                failed(
                    &format!(
                        "Merge {} into {}",
                        short_branch(&request.source),
                        short_branch(&request.destination)
                    ),
                    &error,
                )
            }),
        Confirmed::Discard(entries) => {
            let mut errors = Vec::new();
            for entry in entries {
                match client.call::<rpc::DiscardWorktree>(&entry.request).await {
                    Ok(receipt) => {
                        if receipt.panels_kept > 0 {
                            errors.push(format!(
                                "“{}” was removed, but {} with newer work stayed open. Its entry is kept until you clean it up.",
                                entry.label,
                                plural(receipt.panels_kept as usize, "panel", "panels"),
                            ));
                        }
                        if let Some(error) = receipt.branch_error {
                            errors.push(format!(
                                "Removed, but branch {} could not be deleted: {error}",
                                entry.branch.as_deref().unwrap_or(&entry.label)
                            ));
                        }
                    }
                    Err(error) => {
                        let why = reason(&error);
                        errors.push(format!("Discard failed for “{}”: {why}", entry.label))
                    }
                }
            }
            if errors.is_empty() {
                Ok(())
            } else {
                Err(errors.join("\n"))
            }
        }
    }
}
