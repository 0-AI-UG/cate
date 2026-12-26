use crate::file_rpc::{FileHandoff, FilePath};
use serde::{Deserialize, Serialize};

// Calls that wait for the user's hooks, signing or transfers outlast the hour
// the runtime gives Git for them, or a hook that still works would be reported
// as failed. Git that wrote nothing for two minutes ends long before that.
crate::rpc::methods! {
    include [];
    Worktrees, WORKTREES, "repository.worktrees", () => WorktreeInventory, Workspace, 10000;
    WatchCheckouts, WATCH_CHECKOUTS, "repository.watchCheckouts", CheckoutsWatch => CheckoutsState, Workspace, 30000;
    AdoptWorktree, ADOPT_WORKTREE, "repository.adoptWorktree", AdoptWorktreeRequest => LinkedWorktree, Workspace, 10000;
    ForgetWorktree, FORGET_WORKTREE, "repository.forgetWorktree", ForgetWorktreeRequest => (), Workspace, 10000;
    CreateWorktree, CREATE_WORKTREE, "repository.createWorktree", CreateWorktreeRequest => LinkedWorktree, Workspace, 30000;
    MergeWorktree, MERGE_WORKTREE, "repository.mergeWorktree", MergeWorktreeRequest => (), Workspace, 3660000;
    UpdateWorktree, UPDATE_WORKTREE, "repository.updateWorktree", UpdateWorktreeRequest => UpdateWorktreeOutcome, Workspace, 3660000;
    InspectPullRequest, INSPECT_PULL_REQUEST, "repository.inspectPullRequest", InspectPullRequestRequest => PullRequestHead, Workspace, 12000;
    CheckoutPullRequest, CHECKOUT_PULL_REQUEST, "repository.checkoutPullRequest", CheckoutPullRequestRequest => LinkedWorktree, Workspace, 45000;
    OpenPullRequestWorktree, OPEN_PULL_REQUEST, "repository.openPullRequest", InspectPullRequestRequest => OpenedPullRequest, Workspace, 3960000;
    RemoveWorktree, REMOVE_WORKTREE, "repository.removeWorktree", RemoveWorktreeRequest => WorktreeArchive, Workspace, 30000;
    ReadWorktreeBases, READ_WORKTREE_BASES, "repository.worktreeBases", () => WorktreeBases, Workspace, 30000;
    OpenPullRequests, OPEN_PULL_REQUESTS, "repository.openPullRequests", () => Vec<OpenPullRequest>, Workspace, 30000;
    StartWorktree, START_WORKTREE, "repository.startWorktree", StartWorktreeRequest => StartedWorktree, Workspace, 3660000;
    WorktreeSummary, WORKTREE_SUMMARY, "repository.worktreeSummary", WorktreeSummaryRequest => CheckoutSummary, Workspace, 15000;
    WorktreeSummaries, WORKTREE_SUMMARIES, "repository.worktreeSummaries", () => WorktreeReports, Workspace, 60000;
    ForgetMissingWorktrees, FORGET_MISSING_WORKTREES, "repository.forgetMissingWorktrees", ForgetMissingWorktreesRequest => (), Workspace, 60000;
    MoveEditor, MOVE_EDITOR, "repository.moveEditor", MoveEditorRequest => MoveEditorOutcome, Workspace, 15000;
    InitializeRepository, INITIALIZE_REPOSITORY, "repository.initialize", () => (), Workspace, 30000;
    WorktreePullRequests, WORKTREE_PULL_REQUESTS, "repository.worktreePullRequests", WorktreePullRequestsRequest => WorktreePullRequestReport, Workspace, 120000;
    PublishBranch, PUBLISH_BRANCH, "repository.publishBranch", PushBranchRequest => (), Workspace, 3660000;
    CreatePullRequest, CREATE_PULL_REQUEST, "repository.createPullRequest", PushBranchRequest => CreatedPullRequest, Workspace, 3740000;
    DiscardWorktree, DISCARD_WORKTREE, "repository.discardWorktree", DiscardWorktreeRequest => DiscardedWorktree, Workspace, 120000;
    VerifyWorktreeArchive, VERIFY_WORKTREE_ARCHIVE, "repository.verifyWorktreeArchive", VerifyWorktreeArchiveRequest => WorktreeArchive, Workspace, 30000;
    RestoreWorktree, RESTORE_WORKTREE, "repository.restoreWorktree", RestoreWorktreeRequest => LinkedWorktree, Workspace, 30000;
    Status, STATUS, "repository.status", () => RepositoryStatus, Workspace, 10000;
    PrepareIndexEdit, PREPARE_INDEX_EDIT, "repository.prepareIndexEdit", IndexEditRequest => IndexEditPlan, Workspace, 10000;
    ApplyIndexEdit, APPLY_INDEX_EDIT, "repository.applyIndexEdit", IndexEditPlan => (), Workspace, 15000;
    PrepareCommit, PREPARE_COMMIT, "repository.prepareCommit", CommitPreparationRequest => CommitPreparation, Workspace, 10000;
    CreateCommit, CREATE_COMMIT, "repository.createCommit", CreateCommitRequest => CommitReceipt, Workspace, 7320000;
    PrepareDiscard, PREPARE_DISCARD, "repository.prepareDiscard", DiscardRequest => DiscardPlan, Workspace, 10000;
    ApplyDiscard, APPLY_DISCARD, "repository.applyDiscard", DiscardPlan => (), Workspace, 15000;
    WorktreeStatus, WORKTREE_STATUS, "repository.worktreeStatus", WorktreeRepositorySelection => RepositoryStatus, Workspace, 10000;
    ResolveExternalFile, RESOLVE_EXTERNAL_FILE, "repository.resolveExternalFile", ExternalFileRequest => Option<ExternalFileTarget>, Workspace, 10000;
    Watch, WATCH, "repository.watch", RepositoryWatch => RepositoryWatchResult, Workspace, 10000;
    WorktreeWatch, WORKTREE_WATCH, "repository.watchWorktree", WorktreeWatchRequest => WorktreeWatchResult, Workspace, 10000;
    Diff, DIFF, "repository.diff", DiffRequest => FileDiff, Workspace, 10000;
    WorktreeDiff, WORKTREE_DIFF, "repository.worktreeDiff", WorktreeDiffRequest => FileDiff, Workspace, 10000;
    ApplyCommand, APPLY_COMMAND, "repository.applyCommand", ApplyCommandRequest => ApplyCommandPart, Workspace, 10000;
    CombinedDiff, COMBINED_DIFF, "repository.combinedDiff", CombinedDiffRequest => CombinedFileDiff, Workspace, 10000;
    CombinedStatus, COMBINED_STATUS, "repository.combinedStatus", CombinedStatusRequest => CombinedRepositoryStatus, Workspace, 30000;
    ChangedFiles, CHANGED_FILES, "repository.changedFiles", Comparison => ChangedFileList, Workspace, 10000;
    FilteredChangedFiles, FILTERED_CHANGED_FILES, "repository.filteredChangedFiles", Comparison => ChangedFileList, Workspace, 10000;
    WorktreeChangedFiles, WORKTREE_CHANGED_FILES, "repository.worktreeChangedFiles", WorktreeComparisonRequest => ChangedFileList, Workspace, 10000;
    WorktreeCommitChanges, WORKTREE_COMMIT_CHANGES, "repository.worktreeCommitChanges", WorktreeCommitRequest => ChangedFileList, Workspace, 10000;
    History, HISTORY, "repository.history", HistoryRequest => HistoryPage, Workspace, 10000;
    WorktreeHistory, WORKTREE_HISTORY, "repository.worktreeHistory", WorktreeHistoryRequest => HistoryPage, Workspace, 10000;
    Branches, BRANCHES, "repository.branches", () => BranchInventory, Workspace, 10000;
    CreateBranch, CREATE_BRANCH, "repository.createBranch", CreateBranchRequest => (), Workspace, 3660000;
    SwitchBranch, SWITCH_BRANCH, "repository.switchBranch", SwitchBranchRequest => (), Workspace, 3660000;
    DeleteBranch, DELETE_BRANCH, "repository.deleteBranch", DeleteBranchRequest => (), Workspace, 3660000;
    CleanupBranches, CLEANUP_BRANCHES, "repository.cleanupBranches", CleanupBranchesRequest => BranchCleanupReceipt, Workspace, 3660000;
    ReadStash, READ_STASH, "repository.readStash", StashStateRequest => StashState, Workspace, 10000;
    ApplyStash, APPLY_STASH, "repository.applyStash", StashRequest => (), Workspace, 3660000;
    Remotes, REMOTES, "repository.remotes", () => Vec<RepositoryRemote>, Workspace, 10000;
    FetchRemote, FETCH_REMOTE, "repository.fetchRemote", FetchRemoteRequest => (), Workspace, 3660000;
    PullFastForward, PULL_FAST_FORWARD, "repository.pullFastForward", PullFastForwardRequest => (), Workspace, 3660000;
    PushBranch, PUSH_BRANCH, "repository.pushBranch", PushBranchRequest => (), Workspace, 3660000;
    WorktreeBranches, WORKTREE_BRANCHES, "repository.worktreeBranches", WorktreeRepositorySelection => BranchInventory, Workspace, 10000;
    BranchComparison, BRANCH_COMPARISON, "repository.branchComparison", BranchComparisonRequest => BranchComparisonSelection, Workspace, 10000;
    WorktreeBranchComparison, WORKTREE_BRANCH_COMPARISON, "repository.worktreeBranchComparison", WorktreeBranchComparisonRequest => BranchComparisonSelection, Workspace, 10000;
}

pub const MAX_LINKED_WORKTREES: usize = 64;
pub const MAX_COMMIT_MESSAGE_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitPreparationRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
}

impl CommitPreparationRequest {
    pub fn valid(&self) -> bool {
        valid_repository_checkout(self.checkout.as_ref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitPreparation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
    pub head: Option<String>,
    pub staged_files: u32,
    /// The commit finishes a merge, which needs no staged change.
    pub merging: bool,
    pub observation: [u8; 32],
}

impl CommitPreparation {
    pub fn valid(&self) -> bool {
        valid_repository_checkout(self.checkout.as_ref())
            && self.head.as_deref().is_none_or(valid_commit_id)
            && self.staged_files as usize <= MAX_STATUS_CHANGES
    }

    /// Whether there is something to commit.
    pub fn ready(&self) -> bool {
        self.staged_files > 0 || self.merging
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateCommitRequest {
    pub preparation: CommitPreparation,
    pub message: String,
}

impl CreateCommitRequest {
    pub fn valid(&self) -> bool {
        self.preparation.valid() && self.preparation.ready() && valid_commit_message(&self.message)
    }
}

pub fn valid_commit_message(message: &str) -> bool {
    message.len() <= MAX_COMMIT_MESSAGE_BYTES
        && !message.trim().is_empty()
        && !message.contains('\0')
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitReceipt {
    pub commit: String,
    /// The commit was published, but recording the checkout's HEAD log failed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub head_reflog_warning: bool,
    /// The commit was published, but the post-commit hook could not complete.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub post_commit_hook_warning: bool,
}

impl CommitReceipt {
    pub fn valid(&self) -> bool {
        valid_commit_id(&self.commit)
    }
}

fn valid_commit_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IndexEdit {
    Stage,
    Unstage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IndexEditRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
    pub path: FilePath,
    /// Source of an exact rename in the selected comparison.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_path: Option<FilePath>,
    pub edit: IndexEdit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IndexEditPlan {
    pub request: IndexEditRequest,
    pub observation: [u8; 32],
    pub diff: FileDiff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiscardRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
    pub path: FilePath,
}

impl DiscardRequest {
    pub fn valid(&self) -> bool {
        valid_repository_checkout(self.checkout.as_ref())
            && self.path.within_limit()
            && self.path.is_relative_file()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiscardPlan {
    pub request: DiscardRequest,
    pub observation: [u8; 32],
    /// Index to observed working file before Apply.
    pub diff: FileDiff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeInventory {
    pub repository_present: bool,
    pub linked: Vec<LinkedWorktree>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub records: Vec<WorktreeRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archives: Vec<WorktreeArchive>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoveWorktreeRequest {
    pub registration: FilePath,
    /// The managed registration and checkout binding confirmed by the caller.
    pub observation: String,
}

/// Where a linked checkout stands, as the user's Git reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckoutSummary {
    /// Full object ID; absent before the first commit.
    pub head: Option<String>,
    /// Full reference name; absent on a detached HEAD.
    pub branch: Option<FilePath>,
    /// The branch it is pushed to, such as `origin/topic`. Absent when it was
    /// never published, its remote branch is gone, or it only follows the
    /// branch it started from.
    pub upstream: Option<String>,
    /// Commits the branch has and `upstream` lacks, and the reverse. Zero
    /// without one.
    pub ahead: u32,
    pub behind: u32,
    pub staged: u32,
    /// Changed tracked files, conflicted ones included.
    pub unstaged: u32,
    pub untracked: u32,
    /// Commits on no remote branch: what publishing would send.
    pub unpublished: u32,
    /// Commits that no other branch, remote-tracking branch or tag reaches.
    pub unshared: u32,
    /// Against the branch new work starts from; absent when there is none.
    pub base: Option<BaseStanding>,
}

/// How a checkout stands to `origin`'s default branch, or to the local main
/// branch of a repository without one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BaseStanding {
    /// Full name under refs/remotes/origin or refs/heads.
    pub name: FilePath,
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeSummaryRequest {
    pub checkout: WorktreeRepositorySelection,
    /// Full names of branches deleted together with this one. They save none
    /// of its commits, so `unshared` leaves them out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub discarding: Vec<FilePath>,
}

impl WorktreeSummaryRequest {
    pub fn valid(&self) -> bool {
        self.discarding.len() <= MAX_LINKED_WORKTREES
            && self.discarding.iter().all(FilePath::within_limit)
    }
}

impl CheckoutSummary {
    pub fn dirty(&self) -> bool {
        self.staged > 0 || self.unstaged > 0 || self.untracked > 0
    }

    /// Whether discarding `now` loses nothing that `self` did not show.
    pub fn covers(&self, now: &Self) -> bool {
        self.head == now.head
            && self.branch == now.branch
            && self.unshared >= now.unshared
            && (self.dirty() || !now.dirty())
    }

    /// Commits that are gone once the checkout and its branch are deleted. What
    /// a merged pull request holds is safe, also when it was squashed.
    pub fn commits_lost(&self, pull_request: Option<&WorktreePullRequest>) -> u32 {
        pull_request
            .filter(|pull| pull.state == PullRequestState::Merged)
            .and_then(|pull| pull.ahead)
            .map_or(self.unshared, |ahead| ahead.min(self.unshared))
    }
}

/// Which checkouts Git lists, and the branch each is on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Checkouts {
    /// The workspace folder; absent without a repository or trust.
    pub primary: Option<CheckoutPlace>,
    /// Every other checkout that is there, in the order of their paths.
    pub linked: Vec<CheckoutPlace>,
    /// Ready records whose checkout Git does not list.
    pub missing: std::collections::BTreeSet<cate_model::WorktreeId>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckoutPlace {
    pub path: String,
    /// The short name; absent while no branch is checked out.
    pub branch: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckoutsWatch {
    /// The state the client has. The answer waits for another one.
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckoutsState {
    /// Names this content, also for another runtime.
    pub cursor: String,
    pub checkouts: Checkouts,
}

/// What the runtime knows of the workspace's checkouts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeReports {
    pub repository_present: bool,
    pub checkouts: Vec<WorktreeReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForgetMissingWorktreesRequest {
    /// Only this one; absent for every record Git lists no checkout for.
    pub worktree: Option<cate_model::WorktreeId>,
    /// As in [`DiscardWorktreeRequest`].
    #[serde(with = "cate_model::discards")]
    pub discard: std::collections::BTreeMap<cate_model::PanelId, cate_model::Discard>,
}

/// Show an Editor's file in another checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MoveEditorRequest {
    pub panel: cate_model::PanelId,
    /// Absent for the primary checkout.
    pub worktree: Option<cate_model::WorktreeId>,
    /// The person agreed to lose the edits only this Editor shows.
    pub discard: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MoveEditorOutcome {
    Moved,
    /// Nothing changed: the move would lose unsaved edits.
    Unsaved,
}

/// The status of one ready checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeReport {
    /// Absent for the primary checkout.
    pub path: Option<FilePath>,
    pub summary: CheckoutSummary,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreePullRequestsRequest {
    /// The pull request each checkout at this path was made for. The others
    /// are looked up by their branch.
    pub numbers: std::collections::BTreeMap<String, u32>,
    /// Look only at the checkouts at these paths.
    pub only: Option<std::collections::BTreeSet<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreePullRequestReport {
    pub found: Vec<WorktreePullRequest>,
    /// The checkouts GitHub could not be asked about. One that is in neither
    /// list has no pull request.
    pub unknown: Vec<FilePath>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreePullRequest {
    /// The checkout it belongs to. The primary has none while it is on the
    /// branch new work starts from.
    pub path: FilePath,
    pub number: u32,
    pub state: PullRequestState,
    pub draft: bool,
    pub url: String,
    /// Absent when no check ran.
    pub checks: Option<PullRequestChecks>,
    /// Commits the checkout has past the pull request's last one. Absent when
    /// that commit is not in this repository.
    pub ahead: Option<u32>,
}

/// All checks of a pull request in one: a failing one counts before a running
/// one, and that before those that passed or were skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestChecks {
    Passing,
    Pending,
    Failing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestState {
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreatedPullRequest {
    /// The pull request, or GitHub's page for opening one by hand.
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiscardWorktreeRequest {
    pub worktree: cate_model::WorktreeId,
    /// What the confirmation showed; absent when the folder was missing or Git
    /// could not read it.
    pub shown: Option<CheckoutSummary>,
    /// The person's answers for the bound panels whose running program or
    /// unsaved edits may be lost, never `Discard::Anything`.
    #[serde(with = "cate_model::discards")]
    pub discard: std::collections::BTreeMap<cate_model::PanelId, cate_model::Discard>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiscardedWorktree {
    /// The folder stays because Git no longer knows it as a worktree.
    pub folder_kept: bool,
    /// Why Git kept the branch.
    pub branch_error: Option<String>,
    /// The panels that gained a program or edits while Git ran. They stay
    /// open, and so does the worktree's record.
    pub panels_kept: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeArchive {
    pub registration: FilePath,
    pub state: WorktreeArchiveState,
    /// Present only for a recoverable archive and required to restore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VerifyWorktreeArchiveRequest {
    pub registration: FilePath,
    /// The exact recoverable generation observed in the worktree inventory.
    pub observation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestoreWorktreeRequest {
    pub registration: FilePath,
    pub observation: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorktreeArchiveState {
    Pending,
    Recoverable,
    RestoreBlocked,
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdoptWorktreeRequest {
    /// A native Git registration returned in the linked inventory.
    pub registration: FilePath,
    /// The observed registration and checkout binding from that inventory.
    pub observation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForgetWorktreeRequest {
    pub registration: FilePath,
    /// Evidence that this exact adoption record is recoverably stale.
    pub observation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateWorktreeRequest {
    /// A managed checkout name. The runtime derives both destination paths.
    pub name: String,
    /// The full object ID of the commit to check out.
    pub commit: String,
}

/// The longest name of a new worktree, in bytes.
pub const MAX_WORKTREE_NAME_BYTES: usize = 200;

/// What a new worktree can start from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeBases {
    /// The branches, with the newest commit first.
    pub branches: BranchInventory,
    /// What `WorktreeBase::Default` starts from; absent when that is the
    /// primary checkout's commit.
    pub default: Option<FilePath>,
}

/// One of the workspace's GitHub repository. None are answered when `gh`
/// cannot list them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenPullRequest {
    pub number: u32,
    pub title: String,
    /// The branch it wants merged.
    pub branch: String,
    /// Empty for a deleted account.
    pub author: String,
    pub fork: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartWorktreeRequest {
    /// The name as typed. The runtime derives the branch and folder from it.
    pub name: String,
    pub from: WorktreeBase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum WorktreeBase {
    /// The commit the primary checkout is on.
    Head,
    /// The branch new work starts from: `origin`'s default branch, else the
    /// local main branch. Without either, as `Head`.
    Default,
    /// A full name under refs/heads or refs/remotes.
    Branch(FilePath),
    /// This branch itself, by its full name, instead of a new one from it. One
    /// of a remote becomes a local branch that follows it, unless there is one
    /// of that name. `name` does not matter then.
    Existing(FilePath),
    /// This pull request. `name` is then the branch it wants merged.
    PullRequest(u32),
}

impl StartWorktreeRequest {
    pub fn valid(&self) -> bool {
        self.name.len() <= MAX_WORKTREE_NAME_BYTES
            && match &self.from {
                WorktreeBase::Head | WorktreeBase::Default => true,
                WorktreeBase::Branch(name) | WorktreeBase::Existing(name) => name.within_limit(),
                WorktreeBase::PullRequest(number) => *number > 0,
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartedWorktree {
    pub worktree: LinkedWorktree,
    /// What a hook reported after the worktree was finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// A pull request in its own worktree, new or already there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenedPullRequest {
    /// The worktree's document record.
    pub record: cate_model::WorktreeId,
    pub worktree: LinkedWorktree,
    /// From where it left its target branch to the checkout's commit.
    pub changes: BranchComparisonSelection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckoutPullRequestRequest {
    pub name: String,
    /// The GitHub repository identified by the workspace's origin.
    pub repository: String,
    pub number: u32,
    /// The previously observed full GitHub head commit.
    pub expected_head: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InspectPullRequestRequest {
    pub repository: String,
    pub number: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PullRequestHead {
    pub repository: String,
    pub number: u32,
    pub head: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase", deny_unknown_fields)]
pub enum WorktreeRecord {
    Managed {
        registration: FilePath,
    },
    Creating {
        registration: FilePath,
    },
    Adopted {
        registration: FilePath,
    },
    /// The known registration no longer resolves to the recorded checkout.
    Stale {
        registration: FilePath,
    },
    /// A verified absence permits discarding this exact adoption record.
    StaleAdoption {
        registration: FilePath,
        observation: String,
    },
}

impl WorktreeRecord {
    pub fn registration(&self) -> &FilePath {
        match self {
            Self::Managed { registration }
            | Self::Creating { registration }
            | Self::Adopted { registration }
            | Self::Stale { registration }
            | Self::StaleAdoption { registration, .. } => registration,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkedWorktree {
    /// Native name of the Git registration directory.
    pub registration: FilePath,
    pub locked: bool,
    pub checkout: LinkedCheckout,
    /// Present for a verified checkout and used to confirm mutations.
    pub observation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeRepositorySelection {
    pub registration: FilePath,
    pub observation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MergeWorktreeRequest {
    pub source_checkout: WorktreeRepositorySelection,
    /// The linked checkout's attached branch and full tip observed before confirmation.
    pub source: Branch,
    /// The branch to merge into and its full tip observed before confirmation.
    /// The merge runs in the checkout that is on it. A branch that only
    /// `origin` has yet carries the commit it has there.
    pub destination: Branch,
    /// The person agreed that the primary checkout switches to `destination`,
    /// which no checkout is on.
    pub switch: bool,
}

impl MergeWorktreeRequest {
    pub fn valid(&self) -> bool {
        valid_repository_checkout(Some(&self.source_checkout))
            && self.source.name != self.destination.name
            && valid_worktree_merge_branch(&self.source)
            && valid_worktree_merge_branch(&self.destination)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateWorktreeRequest {
    /// The linked worktree that takes it; none is the main checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
    /// What comes in: a local or a remote-tracking branch.
    pub base: Branch,
    pub linked: Branch,
}

impl UpdateWorktreeRequest {
    pub fn valid(&self) -> bool {
        valid_repository_checkout(self.checkout.as_ref())
            && self.base.name != self.linked.name
            && valid_worktree_merge_branch(&Branch {
                remote: false,
                ..self.base.clone()
            })
            && valid_worktree_merge_branch(&self.linked)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UpdateWorktreeOutcome {
    Updated,
    Conflicts,
}

fn valid_worktree_merge_branch(branch: &Branch) -> bool {
    !branch.remote
        && branch.name.within_limit()
        && branch.name.is_relative_file()
        && valid_commit_id(&branch.commit)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalFileRequest {
    pub checkout: WorktreeRepositorySelection,
    pub path: FilePath,
}

impl ExternalFileRequest {
    pub fn valid(&self) -> bool {
        valid_repository_checkout(Some(&self.checkout))
            && self.path.within_limit()
            && self.path.is_relative_file()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalFileTarget {
    /// Exact absolute path on the source workspace's host.
    pub workspace: FilePath,
    pub proof: FileHandoff,
}

impl ExternalFileTarget {
    pub fn valid_for(&self, request: &ExternalFileRequest) -> bool {
        let path = match &self.workspace {
            FilePath::Utf8(path) => path.as_bytes(),
            FilePath::UnixBytes(path) => path,
            FilePath::WindowsUtf16(_) => return false,
        };
        self.workspace.within_limit()
            && path.strip_prefix(b"/").is_some_and(|relative| {
                relative.split(|&byte| byte == b'/').all(|name| {
                    !name.is_empty() && name != b"." && name != b".." && !name.contains(&0)
                })
            })
            && request.valid()
            && self.proof.valid()
            && self.proof.path == request.path
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeDiffRequest {
    pub checkout: WorktreeRepositorySelection,
    pub diff: DiffRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeComparisonRequest {
    pub checkout: WorktreeRepositorySelection,
    pub area: ChangeArea,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeCommitRequest {
    pub checkout: WorktreeRepositorySelection,
    pub id: String,
    /// Absent for a commit versus its first parent. Otherwise this is the old commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    pub ignore_whitespace: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeHistoryRequest {
    pub checkout: WorktreeRepositorySelection,
    pub history: HistoryRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeBranchComparisonRequest {
    pub checkout: WorktreeRepositorySelection,
    pub comparison: BranchComparisonRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase", deny_unknown_fields)]
pub enum LinkedCheckout {
    Ready { path: FilePath },
    Missing { path: FilePath },
    Unverified,
}

pub const MAX_STATUS_CHANGES: usize = 20_000;
pub const MAX_DIFF_SIDE_BYTES: usize = 32 * 1024;
/// One side of a file whose comparison does not fit in a reply.
pub const MAX_REPOSITORY_SIDE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_REPOSITORY_SIDES_BULK_BYTES: u32 = (2 * (5 + MAX_REPOSITORY_SIDE_BYTES)) as u32;
/// A larger image shows no preview.
pub const MAX_REPOSITORY_IMAGE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_DIFF_HUNKS: usize = 512;

/// The significant characters of one LF-delimited line in Ignore Whitespace mode.
pub fn comparison_line_chars(line: &str) -> impl Iterator<Item = char> + '_ {
    line.chars()
        .filter(|ch| !matches!(ch, ' ' | '\t' | '\r' | '\n'))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepositoryStatus {
    pub repository_present: bool,
    /// Full object ID. An unborn repository has no HEAD commit yet.
    pub head: Option<String>,
    pub changes: Vec<FileStatus>,
    /// There are more changes than `changes` holds.
    pub truncated: bool,
}

/// The files of one comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangedFileList {
    pub files: Vec<ChangedFile>,
    /// There are more changes than `files` holds.
    pub truncated: bool,
    /// The changed lines of each file between two commits, none for a file
    /// without text. Empty for a comparison that counts elsewhere.
    pub counts: Vec<Option<DiffLineCounts>>,
}

impl From<Vec<ChangedFile>> for ChangedFileList {
    fn from(files: Vec<ChangedFile>) -> Self {
        Self {
            files,
            counts: Vec::new(),
            truncated: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepositoryRevision {
    pub epoch: cate_model::EpochId,
    /// Changes when the bounded status inventory changes.
    pub status: u64,
    /// Also changes for staged object IDs and bounded working diff-side bytes.
    pub content: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepositoryWatch {
    pub after: Option<RepositoryRevision>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum RepositoryWatchResult {
    Changed {
        revision: RepositoryRevision,
        status: RepositoryStatus,
    },
    Unchanged {
        revision: RepositoryRevision,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeWatchRequest {
    pub checkout: WorktreeRepositorySelection,
    pub after: Option<WorktreeWatchCursor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeWatchCursor {
    pub epoch: cate_model::EpochId,
    pub checkout: WorktreeRepositorySelection,
    /// Opaque digest of the bounded status inventory.
    pub status: String,
    /// Opaque digest that also covers staged IDs and bounded working bytes.
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum WorktreeWatchResult {
    Changed {
        cursor: WorktreeWatchCursor,
        status: RepositoryStatus,
    },
    Unchanged {
        cursor: WorktreeWatchCursor,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileStatus {
    pub path: FilePath,
    pub previous_path: Option<FilePath>,
    pub area: ChangeArea,
    pub kind: ChangeKind,
}

/// Reads the shell command that applies a whole comparison elsewhere. It
/// changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApplyCommandRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
    /// Absent for HEAD versus the checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<Comparison>,
    /// Leaves out files that differ only in whitespace.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignore_whitespace: bool,
    /// The `next` of the part before this one; absent for the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<ApplyCommandCursor>,
}

/// Where the next part of a command begins, and the command it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApplyCommandCursor {
    pub offset: u32,
    pub digest: String,
}

/// A command does not fit in one reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApplyCommandPart {
    pub text: String,
    pub next: Option<ApplyCommandCursor>,
}

impl ApplyCommandRequest {
    pub fn valid(&self) -> bool {
        valid_repository_checkout(self.checkout.as_ref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CombinedStatusRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignore_whitespace: bool,
    /// The `next` of the page before this one; absent for the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<StatusCursor>,
}

impl CombinedStatusRequest {
    pub fn valid(&self) -> bool {
        valid_repository_checkout(self.checkout.as_ref())
            && self.after.as_ref().is_none_or(StatusCursor::valid)
    }
}

/// Where a page of the Changes list ended. The next page is refused once the
/// list itself is another one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatusCursor {
    pub path: FilePath,
    pub list: String,
}

impl StatusCursor {
    pub fn valid(&self) -> bool {
        self.path.within_limit()
            && self.path.is_relative_file()
            && self.list.len() == 64
            && self.list.bytes().all(|byte| byte.is_ascii_hexdigit())
    }
}

/// How the checkout's branch stands to its upstream.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BranchPosition {
    /// Full reference name; absent on a detached HEAD.
    pub branch: Option<FilePath>,
    /// Commits only the branch has, and only its upstream. Zero without one.
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CombinedRepositoryStatus {
    pub repository_present: bool,
    pub head: Option<String>,
    /// Only the first page carries it.
    pub position: Option<BranchPosition>,
    pub rows: Vec<CombinedStatusRow>,
    /// There are more changes than Cate lists.
    pub truncated: bool,
    pub next: Option<StatusCursor>,
}

impl CombinedRepositoryStatus {
    pub fn valid(&self) -> bool {
        if !self.repository_present {
            return *self == Self::default();
        }
        if self.rows.len() > MAX_STATUS_CHANGES
            || self.next.as_ref().is_some_and(|next| !next.valid())
            || self
                .head
                .as_deref()
                .is_some_and(|head| !valid_commit_id(head))
        {
            return false;
        }
        let mut paths = std::collections::BTreeSet::new();
        self.rows.iter().all(|row| {
            paths.insert(&row.index_path)
                && (row.staged.is_some() || row.working.is_some())
                && row.staged.as_ref().is_none_or(|staged| {
                    valid_combined_row(staged, ChangeArea::Staged) && staged.path == row.index_path
                })
                && row.working.as_ref().is_none_or(|working| {
                    valid_combined_row(working, ChangeArea::Working)
                        && working.previous_path.as_ref().unwrap_or(&working.path)
                            == &row.index_path
                })
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CombinedStatusRow {
    pub index_path: FilePath,
    pub staged: Option<FileStatus>,
    pub working: Option<FileStatus>,
    pub net: Option<DiffLineCounts>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CombinedDiffRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<FileStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working: Option<FileStatus>,
}

impl CombinedDiffRequest {
    pub fn valid(&self) -> bool {
        (self.staged.is_some() || self.working.is_some())
            && valid_repository_checkout(self.checkout.as_ref())
            && self
                .staged
                .as_ref()
                .is_none_or(|row| valid_combined_row(row, ChangeArea::Staged))
            && self
                .working
                .as_ref()
                .is_none_or(|row| valid_combined_row(row, ChangeArea::Working))
    }
}

pub(crate) fn valid_repository_checkout(checkout: Option<&WorktreeRepositorySelection>) -> bool {
    checkout.is_none_or(|checkout| {
        checkout.registration.is_name()
            && checkout.observation.len() == 64
            && checkout
                .observation
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
    })
}

fn valid_combined_row(row: &FileStatus, area: ChangeArea) -> bool {
    row.area == area
        && row.path.within_limit()
        && row.path.is_relative_file()
        && match (&row.previous_path, row.kind) {
            (Some(previous), ChangeKind::Renamed) => {
                previous != &row.path && previous.within_limit() && previous.is_relative_file()
            }
            (None, kind) => kind != ChangeKind::Renamed,
            _ => false,
        }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CombinedFileDiff {
    pub staged: Option<FileDiff>,
    pub working: Option<FileDiff>,
    /// HEAD-to-working counts when both captured outer sides support a text diff.
    pub net: Option<DiffLineCounts>,
}

impl CombinedFileDiff {
    pub fn valid_for(&self, request: &CombinedDiffRequest) -> bool {
        self.staged.is_some() == request.staged.is_some()
            && self.working.is_some() == request.working.is_some()
            && self
                .staged
                .as_ref()
                .zip(self.working.as_ref())
                .is_none_or(|(staged, working)| staged.new == working.old)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiffLineCounts {
    pub additions: u32,
    pub deletions: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeArea {
    Staged,
    Working,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeKind {
    Added,
    Deleted,
    Modified,
    Renamed,
    TypeChanged,
    Conflicted,
    Untracked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiffRequest {
    pub comparison: Comparison,
    pub path: FilePath,
    #[serde(default)]
    pub previous_path: Option<FilePath>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Comparison {
    /// Current HEAD versus the index.
    Staged,
    /// Index versus the current checkout.
    Working,
    /// The immutable commit versus its first parent, or the empty tree for a root commit.
    Commit { id: String },
    /// Immutable, full object IDs for the commits.
    Commits { old: String, new: String },
}

/// A file to load on demand with the same comparison in a [DiffRequest].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangedFile {
    pub path: FilePath,
    pub previous_path: Option<FilePath>,
    pub kind: ChangeKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileDiff {
    pub old: DiffSide,
    pub new: DiffSide,
    /// Half-open, zero-indexed line ranges into the corresponding text sides.
    /// Absent when either side is unavailable for text diffing or the hunk limit is exceeded.
    pub hunks: Option<Vec<DiffHunk>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum DiffSide {
    Missing,
    Text { text: String },
    Binary,
    TooLarge,
    Unsupported,
}

pub fn is_repository_image(path: &FilePath) -> bool {
    const EXTENSIONS: &[&[u8]] = &[
        b".png", b".jpg", b".jpeg", b".gif", b".webp", b".avif", b".svg",
    ];
    EXTENSIONS.iter().any(|suffix| match path {
        FilePath::Utf8(path) => path
            .as_bytes()
            .get(path.len().saturating_sub(suffix.len())..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix)),
        FilePath::UnixBytes(path) => path
            .get(path.len().saturating_sub(suffix.len())..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix)),
        FilePath::WindowsUtf16(path) => path
            .get(path.len().saturating_sub(suffix.len())..)
            .is_some_and(|tail| {
                tail.len() == suffix.len()
                    && tail.iter().zip(*suffix).all(|(&wide, byte)| {
                        u8::try_from(wide).is_ok_and(|wide| wide.eq_ignore_ascii_case(byte))
                    })
            }),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepositorySide {
    Missing,
    Unavailable,
    Bytes(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositorySides {
    pub old: RepositorySide,
    pub new: RepositorySide,
}

impl RepositorySides {
    /// A bulk body contains the old side followed by the new side. Each side
    /// starts with a tag. File bytes follow a little-endian length.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut body = Vec::new();
        for side in [&self.old, &self.new] {
            match side {
                RepositorySide::Missing => body.push(0),
                RepositorySide::Unavailable => body.push(1),
                RepositorySide::Bytes(bytes) => {
                    if bytes.len() > MAX_REPOSITORY_SIDE_BYTES {
                        return None;
                    }
                    body.push(2);
                    body.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                    body.extend_from_slice(bytes);
                }
            }
        }
        Some(body)
    }

    pub fn decode(mut body: &[u8]) -> Option<Self> {
        fn side(body: &mut &[u8]) -> Option<RepositorySide> {
            let (&tag, rest) = body.split_first()?;
            *body = rest;
            match tag {
                0 => Some(RepositorySide::Missing),
                1 => Some(RepositorySide::Unavailable),
                2 => {
                    let (size, rest) = body.split_at_checked(4)?;
                    let size = u32::from_le_bytes(size.try_into().ok()?) as usize;
                    if size > MAX_REPOSITORY_SIDE_BYTES {
                        return None;
                    }
                    let (image, rest) = rest.split_at_checked(size)?;
                    *body = rest;
                    Some(RepositorySide::Bytes(image.to_vec()))
                }
                _ => None,
            }
        }
        if body.len() > MAX_REPOSITORY_SIDES_BULK_BYTES as usize {
            return None;
        }
        let old = side(&mut body)?;
        let new = side(&mut body)?;
        body.is_empty().then_some(Self { old, new })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiffHunk {
    pub old_start: u32,
    pub old_end: u32,
    pub new_start: u32,
    pub new_end: u32,
}

pub const MAX_HISTORY_PAGE: u16 = 64;
pub const MAX_HISTORY_COMMITS: u16 = 2048;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryRequest {
    pub limit: u16,
    #[serde(default)]
    pub cursor: Option<HistoryCursor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryCursor {
    /// Full object ID of the first checkout commit in the history.
    pub head: String,
    /// Digest of the checkout's shallow boundary.
    pub shallow: String,
    pub offset: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryPage {
    pub repository_present: bool,
    pub head: Option<String>,
    pub commits: Vec<HistoryCommit>,
    pub next: Option<HistoryCursor>,
    /// The visible history reached the checkout history window.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryCommit {
    pub hash: String,
    pub parents: Vec<String>,
    pub title: String,
    pub author_name: String,
    pub author_email: String,
    pub author_seconds: i64,
    pub author_offset_seconds: i32,
    /// The repository is shallow at this commit, so traversal stops here.
    pub shallow: bool,
}

/// What one branch list holds. The oldest branches of a larger repository are
/// left out.
pub const MAX_BRANCHES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateBranchRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
    /// A short local branch name.
    pub name: String,
    /// The full object ID of the new branch's first tip, or None for an unborn start.
    pub start: Option<String>,
    /// The full commit ID observed at HEAD, or None for an unborn checkout.
    pub expected_head: Option<String>,
    /// The full symbolic ref at HEAD, or None for a detached checkout.
    pub expected_branch: Option<FilePath>,
}

impl CreateBranchRequest {
    pub fn valid(&self) -> bool {
        valid_repository_checkout(self.checkout.as_ref())
            && valid_branch_name(&self.name)
            && self.start.as_deref().is_none_or(valid_commit_id)
            && self.expected_head.as_deref().is_none_or(valid_commit_id)
            && self
                .expected_branch
                .as_ref()
                .is_none_or(FilePath::within_limit)
            && (self.expected_head.is_some() || self.expected_branch.is_some())
            && (self.start.is_some() || self.expected_head.is_none())
    }
}

/// The branch that free text names: "fix the login bug" is
/// `fix-the-login-bug`, and `feat/x` stays as it is.
pub fn branch_name(typed: &str) -> String {
    let words: Vec<_> = typed.split_whitespace().collect();
    words
        .join("-")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'))
        .collect::<String>()
        .trim_matches('-')
        .to_owned()
}

pub fn valid_branch_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 240
        && !matches!(name, "HEAD" | "@")
        && !name.starts_with('-')
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("@{")
        && !name.bytes().any(|byte| {
            matches!(
                byte,
                0..=32 | 127 | b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\'
            )
        })
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BranchInventory {
    pub repository_present: bool,
    /// The full symbolic ref at HEAD. This is present even on an unborn branch.
    pub current: Option<FilePath>,
    /// A full commit ID, including when HEAD is detached.
    pub head: Option<String>,
    pub branches: Vec<Branch>,
}

/// The most remotes `repository.remotes` lists, and the longest name in bytes.
/// A checkout past either limit is an error, not a shortened list.
pub const MAX_REMOTES: usize = 256;
pub const MAX_REMOTE_NAME_BYTES: usize = 1024;

/// A configured Git remote. Its address stays in the runtime, since it can
/// contain credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepositoryRemote {
    pub name: FilePath,
    /// `owner/name` as configured, or none for a remote outside github.com.
    /// GitHub ignores its case.
    pub github: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Branch {
    /// A full name under refs/heads or refs/remotes, in native encoding.
    pub name: FilePath,
    /// The immutable commit ID observed at this ref.
    pub commit: String,
    pub remote: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwitchBranchRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
    /// The exact ref and commit captured from the branch inventory.
    pub target: Branch,
    pub expected_head: Option<String>,
    pub expected_branch: Option<FilePath>,
}

impl SwitchBranchRequest {
    pub fn valid(&self) -> bool {
        valid_repository_checkout(self.checkout.as_ref())
            && self.target.name.within_limit()
            && self.target.name.is_relative_file()
            && valid_commit_id(&self.target.commit)
            && self.expected_head.as_deref().is_none_or(valid_commit_id)
            && self
                .expected_branch
                .as_ref()
                .is_none_or(FilePath::within_limit)
            && (self.expected_head.is_some() || self.expected_branch.is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteBranchRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
    /// The exact local ref and commit captured from the branch inventory.
    pub target: Branch,
    pub expected_head: Option<String>,
    pub expected_branch: Option<FilePath>,
}

impl DeleteBranchRequest {
    pub fn valid(&self) -> bool {
        valid_repository_checkout(self.checkout.as_ref())
            && !self.target.remote
            && self.target.name.within_limit()
            && self.target.name.is_relative_file()
            && valid_commit_id(&self.target.commit)
            && self.expected_head.as_deref().is_none_or(valid_commit_id)
            && self
                .expected_branch
                .as_ref()
                .is_none_or(FilePath::within_limit)
            && (self.expected_head.is_some() || self.expected_branch.is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupBranchesRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
    pub targets: Vec<Branch>,
    pub expected_head: Option<String>,
    pub expected_branch: Option<FilePath>,
}

impl CleanupBranchesRequest {
    pub fn valid(&self) -> bool {
        if self.targets.is_empty()
            || self.targets.len() > MAX_BRANCHES
            || !valid_repository_checkout(self.checkout.as_ref())
            || !self.expected_head.as_deref().is_none_or(valid_commit_id)
            || !self
                .expected_branch
                .as_ref()
                .is_none_or(FilePath::within_limit)
            || (self.expected_head.is_none() && self.expected_branch.is_none())
        {
            return false;
        }
        let mut names = std::collections::BTreeSet::new();
        self.targets.iter().all(|target| {
            !target.remote
                && target.name.within_limit()
                && target.name.is_relative_file()
                && valid_commit_id(&target.commit)
                && self.expected_branch.as_ref() != Some(&target.name)
                && names.insert(&target.name)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BranchCleanupReceipt {
    pub deleted: u32,
    pub kept: u32,
    pub unconfirmed: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StashStateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
}

impl StashStateRequest {
    pub fn valid(&self) -> bool {
        valid_repository_checkout(self.checkout.as_ref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StashState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
    pub head: Option<String>,
    pub branch: Option<FilePath>,
    pub top: Option<String>,
}

impl StashState {
    pub fn valid(&self) -> bool {
        valid_repository_checkout(self.checkout.as_ref())
            && self.head.as_deref().is_none_or(valid_commit_id)
            && self.branch.as_ref().is_none_or(FilePath::within_limit)
            && self.top.as_deref().is_none_or(valid_commit_id)
            && (self.head.is_some() || self.branch.is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StashRequest {
    pub observation: StashState,
    pub operation: StashOperation,
}

impl StashRequest {
    pub fn valid(&self) -> bool {
        self.observation.valid()
            && match &self.operation {
                StashOperation::Save { message } => {
                    self.observation.head.is_some()
                        && message.as_deref().is_none_or(valid_commit_message)
                }
                StashOperation::Pop => self.observation.top.is_some(),
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum StashOperation {
    Save { message: Option<String> },
    Pop,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FetchRemoteRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
}

impl FetchRemoteRequest {
    pub fn valid(&self) -> bool {
        self.remote.as_deref().is_none_or(|name| {
            name.len() <= 128
                && !name.starts_with('-')
                && !name.contains("..")
                && name.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/')
                })
                && name.split('/').all(|part| {
                    !part.is_empty()
                        && !part.starts_with('.')
                        && !part.ends_with('.')
                        && !part.ends_with(".lock")
                })
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PullFastForwardRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WorktreeRepositorySelection>,
    pub expected_head: String,
    pub expected_branch: FilePath,
}

impl PullFastForwardRequest {
    pub fn valid(&self) -> bool {
        valid_repository_checkout(self.checkout.as_ref())
            && valid_commit_id(&self.expected_head)
            && self.expected_branch.within_limit()
            && self.expected_branch.is_relative_file()
    }
}

/// Push binds the same attached checkout and immutable HEAD observation as Pull.
pub type PushBranchRequest = PullFastForwardRequest;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BranchComparisonRequest {
    /// Full commit IDs captured during branch selection.
    pub base: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BranchComparisonSelection {
    /// The merge base and selected target for a commit comparison.
    pub old: String,
    pub new: String,
}
