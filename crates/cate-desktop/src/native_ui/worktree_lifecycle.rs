//! Worktree lifecycle from the canvas Worktrees menu, ported from the
//! legacy `parallelWork` flows: create a worktree from a branch or a pull
//! request, update a linked worktree from the primary branch, and
//! merge or discard one after a confirmation. Merge and discard first read
//! the exact branches and checkout observations the runtime will check, and
//! the confirmation carries them, so the runtime refuses the request if
//! either side moved in between. Discard deletes the checkout and its branch
//! and closes its panels (legacy `discardWorktrees`); one confirmation names
//! everything that is lost.
//! The view asks; this session calls the runtime and keeps the busy row,
//! the confirmation and the last error.

use super::{
    background::Background, checkout_names::folder_name, repository::attached_branch,
    terminal_file_link::worktree_selection, worker::admitted_epoch,
};
use cate_client::TrustState;
use cate_desktop::{DocumentTransportError, LocalReconnectSession, RepositoryRequests};
use cate_model::{Document, EpochId, PanelId, WorktreeId};
use cate_protocol::{
    RpcError,
    file_rpc::FilePath,
    repository_rpc::{
        self as rpc, Branch, BranchInventory, CheckoutSummary, Checkouts, CheckoutsState,
        CheckoutsWatch, DiscardWorktreeRequest, FetchRemoteRequest, ForgetMissingWorktreesRequest,
        LinkedCheckout, MergeWorktreeRequest, MoveEditorOutcome, MoveEditorRequest,
        PushBranchRequest, StartWorktreeRequest, UpdateWorktreeOutcome, UpdateWorktreeRequest,
        WorktreeBases, WorktreeInventory, WorktreePullRequest, WorktreePullRequestsRequest,
        WorktreeReports, WorktreeRepositorySelection, WorktreeSummaryRequest,
    },
    runtime_rpc::{WorkspaceSettings, WorkspaceSettingsFeed},
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Notify;

#[cfg(test)]
mod tests;

const RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// What the person answered for the panels of one worktree before it goes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PanelAnswers {
    /// Passed to the runtime unchanged, so that it refuses newer work.
    pub discard: BTreeMap<PanelId, cate_model::Discard>,
    /// An Editor had unsaved text, which may now be saved in the checkout.
    pub edited: bool,
}

pub(super) type CloseAnswers = BTreeMap<WorktreeId, PanelAnswers>;

/// What the Worktrees menu asks of the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WorktreeIntent {
    /// Read what a worktree can start from, after a fetch if wanted.
    LoadBases {
        fetch: bool,
    },
    /// Read the status and pull request of every checkout.
    LoadReports(WorktreePullRequestsRequest),
    Create(StartWorktreeRequest),
    /// Push the checkout's branch to origin; `None` is the primary checkout.
    Publish(Option<WorktreeId>),
    CreatePullRequest(Option<WorktreeId>),
    /// Bring the primary branch into worktree `id`; conflicts stay there.
    Update(WorktreeId),
    PrepareMerge(WorktreeId),
    PrepareDiscard(Vec<WorktreeId>),
    /// Drop the entries of worktrees Git no longer lists.
    ForgetMissing(ForgetMissingWorktreesRequest),
    Initialize,
    /// Show an Editor's file in another checkout, from its tab.
    MoveEditor(MoveEditorRequest),
    /// Confirmed, and every panel that asks before it closes was answered.
    Confirm(Arc<WorktreeConfirmation>, CloseAnswers),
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
    pub pull_requests: BTreeMap<String, WorktreePullRequest>,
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

    fn find_pull_requests(&mut self, found: Vec<WorktreePullRequest>) {
        self.pull_requests = found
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
    pub loading: bool,
    pub error: Option<String>,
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

impl WorktreeConfirmation {
    /// The worktrees that go, whose panels ask before they close.
    pub fn discards(&self) -> Vec<WorktreeId> {
        match &self.action {
            Confirmed::Merge { .. } => Vec::new(),
            Confirmed::Discard(entries) => entries
                .iter()
                .map(|entry| entry.request.worktree.clone())
                .collect(),
        }
    }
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
    Update(WorktreeId),
    PrepareMerge(WorktreeId),
    PrepareDiscard(Vec<WorktreeId>),
    ForgetMissing(ForgetMissingWorktreesRequest),
    Initialize,
    Apply(Arc<WorktreeConfirmation>, CloseAnswers),
}

#[derive(Default)]
pub(super) struct WorktreeLifecycle {
    screen: WorktreeLifecycleScreen,
    job: Option<Job>,
    /// The bases to ask for, and whether to fetch first.
    bases_wanted: Option<bool>,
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
    close_panels: bool,
) -> Vec<String> {
    let bound = bound_panels(document, id).count();
    let mut lines = Vec::new();
    if bound > 0 {
        let panels = plural(bound, "open panel", "open panels");
        lines.push(if close_panels {
            format!("Its {panels} will be closed.")
        } else {
            format!("Its {panels} will move to the primary checkout.")
        });
    }
    if matches!(checkout, Checkout::Known(summary, _) if summary.dirty()) {
        lines.push("WARNING: uncommitted changes here will be lost.".into());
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
    worktrees: &[WorktreeId],
    checkouts: Vec<Checkout>,
    close_panels: bool,
) -> Result<WorktreeConfirmation, String> {
    let mut entries = Vec::new();
    let mut lost = Vec::new();
    for (id, checkout) in worktrees.iter().zip(checkouts) {
        lost.push(warnings(document, id, &checkout, close_panels));
        let shown = match checkout {
            Checkout::Known(summary, _) => Some(summary),
            Checkout::Missing | Checkout::Unknown => None,
        };
        let branch = shown
            .as_ref()
            .and_then(|summary| summary.branch.as_ref())
            .map(short_name);
        entries.push(Discard {
            label: worktree_label(document, id, branch.clone()),
            branch,
            request: DiscardWorktreeRequest {
                worktree: id.clone(),
                shown,
                discard: BTreeMap::new(),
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
            let panels = if close_panels {
                "This deletes their checkouts and branches and closes their panels."
            } else {
                "This deletes their checkouts and branches."
            };
            let mut parts = vec![panels.to_owned()];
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

/// Whether discarding a worktree closes its panels.
fn closes_panels(settings: &WorkspaceSettingsFeed) -> bool {
    let (WorkspaceSettingsFeed::Snapshot { values, .. }
    | WorkspaceSettingsFeed::Change { patch: values, .. }) = settings;
    values
        .get("closeWorktreePanelsOnDelete")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true)
}

async fn prepare_discard(
    client: &RepositoryRequests,
    document: &Document,
    checkouts: &Checkouts,
    worktrees: &[WorktreeId],
) -> Result<WorktreeConfirmation, String> {
    // A commit on two of them is lost only when both go. A branch that changes
    // while this reads makes the runtime refuse the discard.
    let discarding: Vec<_> = worktrees
        .iter()
        .filter_map(|id| {
            let path = &document.worktrees.get(id)?.path;
            let place = checkouts.linked.iter().find(|place| place.path == *path)?;
            let branch = place.branch.as_ref()?;
            Some(FilePath::Utf8(format!("refs/heads/{branch}")))
        })
        .collect();
    let settings = client
        .call::<WorkspaceSettings>(&())
        .await
        .map_err(|error| failed("Reading the workspace settings", &error))?;
    let inventory = client
        .call::<rpc::Worktrees>(&())
        .await
        .map_err(|error| failed("Reading the worktrees", &error))?;
    let mut read = Vec::new();
    for id in worktrees {
        read.push(read_checkout(client, document, &inventory, id, &discarding).await);
    }
    discard_confirmation(document, worktrees, read, closes_panels(&settings))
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
            WorktreeIntent::LoadReports(request) => {
                self.reports_wanted = Some(request);
                return;
            }
            // A tab does not wait for the menu's confirmations.
            WorktreeIntent::MoveEditor(request) => {
                self.editor_moves.push_back(request);
                return;
            }
            WorktreeIntent::LoadBases { fetch } => {
                self.bases_wanted = Some(fetch);
                let bases = &mut self.screen.bases;
                *bases = BasesScreen {
                    // A refresh keeps the rows it replaces.
                    list: bases.list.take().filter(|_| fetch),
                    loading: true,
                    error: None,
                };
                return;
            }
            WorktreeIntent::Cancel(confirmation) => {
                if self.shows(&confirmation) {
                    self.screen.confirmation = None;
                    self.screen.busy = None;
                }
                return;
            }
            WorktreeIntent::Confirm(confirmation, answers) => {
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
                (Job::Apply(confirmation, answers), busy)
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
            WorktreeIntent::Update(id) => {
                (Job::Update(id.clone()), Some(WorktreeBusy::Worktree(id)))
            }
            WorktreeIntent::PrepareMerge(id) => (
                Job::PrepareMerge(id.clone()),
                Some(WorktreeBusy::Worktree(id)),
            ),
            WorktreeIntent::PrepareDiscard(worktrees) => {
                let first = worktrees.first().cloned();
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

    /// Asks for the bases the form wants and takes the answer, which can wait
    /// for the remote and for GitHub.
    pub fn reconcile(&mut self, client: &mut LocalReconnectSession) {
        if let Some(reports) = client.take_worktree_summaries() {
            Arc::make_mut(&mut self.screen.reports).summarize(reports);
        }
        if let Some(found) = client.take_worktree_pull_requests() {
            Arc::make_mut(&mut self.screen.reports).find_pull_requests(found.found);
        }
        if let Some(request) = &self.reports_wanted
            && client.request_worktree_reports(request)
        {
            self.reports_wanted = None;
        }
        let answer = client.take_worktree_bases();
        self.settle_bases(answer, client.worktree_bases_requested());
        if let Some(fetch) = self.bases_wanted {
            let trust = client.session().trust().map(|trust| trust.state());
            if client.request_worktree_bases(fetch) {
                self.bases_wanted = None;
            } else if matches!(
                trust,
                Some(
                    TrustState::Untrusted
                        | TrustState::AwaitingDecision
                        | TrustState::Blocked
                        | TrustState::Stopped
                )
            ) {
                // The runtime answers this only for a trusted folder.
                self.bases_wanted = None;
                self.accept_bases(Err(RpcError {
                    code: cate_protocol::RpcErrorCode::Unauthorized,
                    message: String::new(),
                }));
            }
        }
    }

    /// Takes the answer, or asks again when the connection lost the request.
    fn settle_bases(&mut self, answer: Option<Result<WorktreeBases, RpcError>>, requested: bool) {
        if self.bases_wanted.is_some() || !self.screen.bases.loading {
            return;
        }
        match answer {
            Some(answer) => self.accept_bases(answer),
            None if !requested => self.bases_wanted = Some(false),
            None => {}
        }
    }

    fn accept_bases(&mut self, answer: Result<WorktreeBases, RpcError>) {
        let bases = &mut self.screen.bases;
        bases.loading = false;
        match answer {
            Ok(list) => bases.list = Some(Arc::new(list)),
            Err(error) => {
                bases.error = Some(if error.message.is_empty() {
                    "Could not load branches and pull requests.".into()
                } else {
                    error.message
                });
            }
        }
    }

    /// Takes what finished and starts what is queued. It runs beside the
    /// workspace's other work; `ended` wakes the worker for the next call.
    /// Answers whether a Git operation ended, also one that was refused.
    pub fn drive(&mut self, client: &LocalReconnectSession, ended: &Arc<Notify>) -> bool {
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
            JobResult::Confirm(confirmation) => {
                self.screen.confirmation = Some(Arc::new(*confirmation));
                Ok(())
            }
        });
        // The row stays busy only while its confirmation is open.
        if self.screen.confirmation.is_none() {
            self.screen.busy = None;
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
        Job::Update(id) => update(client, document, &id).await.map(done),
        Job::PrepareMerge(id) => prepare_merge(client, document, checkouts, &id)
            .await
            .map(|confirmation| JobResult::Confirm(Box::new(confirmation))),
        Job::PrepareDiscard(worktrees) => prepare_discard(client, document, checkouts, &worktrees)
            .await
            .map(|confirmation| JobResult::Confirm(Box::new(confirmation))),
        Job::ForgetMissing(request) => forget_missing(client, &request).await.map(done),
        Job::Initialize => client
            .call::<rpc::InitializeRepository>(&())
            .await
            .map(done)
            .map_err(|error| format!("Couldn’t initialize git: {error}")),
        Job::Apply(confirmation, answers) => apply(client, document, &confirmation, answers)
            .await
            .map(done),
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
            if request.worktree.is_none() {
                format!("Cleanup failed: {error}")
            } else {
                format!("Couldn’t remove this entry: {error}")
            }
        })
}

/// Merge the branch work starts from into worktree `id`, as `origin` has it
/// now. Without an answer from there what was fetched last has to do.
async fn update(
    client: &RepositoryRequests,
    document: &Document,
    id: &WorktreeId,
) -> Result<(), String> {
    let _ = client
        .call::<rpc::FetchRemote>(&FetchRemoteRequest { remote: None })
        .await;
    let checkout = selection(client, document, id).await?;
    let base = read_summary(client, checkout.clone(), &[])
        .await
        .map_err(|error| failed("Reading the worktree", &error))?
        .base;
    let linked = client
        .call::<rpc::WorktreeBranches>(&checkout)
        .await
        .map_err(|error| failed("Reading the worktree branches", &error))?;
    let base = base.and_then(|base| {
        let mut branches = linked.branches.iter();
        branches.find(|branch| branch.name == base.name)
    });
    let (Some(base), Some(branch)) = (base, attached_branch(&linked)) else {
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

/// What the person accepted to lose of a checkout that now holds `now`, after
/// its panels asked: a file saved there goes with it, other commits do not.
fn after_asking(shown: CheckoutSummary, now: CheckoutSummary) -> CheckoutSummary {
    if now.branch == shown.branch && now.head == shown.head && now.unshared <= shown.unshared {
        now
    } else {
        shown
    }
}

async fn apply(
    client: &RepositoryRequests,
    document: &Document,
    confirmation: &WorktreeConfirmation,
    mut answers: CloseAnswers,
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
                let mut request = entry.request.clone();
                let closed = answers.remove(&request.worktree).unwrap_or_default();
                request.discard = closed.discard;
                if closed.edited
                    && let Some(shown) = request.shown.take()
                {
                    let now = match selection(client, document, &request.worktree).await {
                        Ok(checkout) => read_summary(client, checkout, &[]).await.ok(),
                        Err(_) => None,
                    };
                    request.shown = Some(match now {
                        Some(now) => after_asking(shown, now),
                        None => shown,
                    });
                }
                match client.call::<rpc::DiscardWorktree>(&request).await {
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
                        errors.push(format!("Discard failed for “{}”: {error}", entry.label))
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
