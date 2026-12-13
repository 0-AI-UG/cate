use super::{
    bind_button_action,
    design::{self, Glyph, MenuButton, MenuRow},
    pull_requests::{PullRequestsIntent, PullRequestsScreen},
    repository_diff,
};
use crate::native_ui::design::ui_px;
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        Branch, BranchCleanupReceipt, BranchInventory, BranchPosition, ChangeKind, ChangedFile,
        CheckoutPullRequestRequest, CleanupBranchesRequest, CombinedFileDiff, CommitPreparation,
        Comparison, DeleteBranchRequest, DiffSide, DiscardPlan, DiscardRequest, FileDiff,
        HistoryPage, IndexEdit, IndexEditPlan, IndexEditRequest, InspectPullRequestRequest,
        LinkedWorktree, MAX_COMMIT_MESSAGE_BYTES, StashOperation, WorktreeRepositorySelection,
        WorktreeWatchCursor, valid_branch_name, valid_commit_message,
    },
};
use gpui_kit::{
    AccessibleAction, AnyElement, ClipboardItem, Context, Div, Entity, Hsla, ImageSource,
    IntoElement, MouseButton, ObjectFit, Render, Role, ScrollHandle, Window,
    base::{Disableable, Selectable, StyledExt},
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        diff::{Diff, DiffInlineUnit, DiffMode, DiffState},
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
    },
    div, img, point,
    prelude::*,
    px,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    sync::Arc,
};

/// Rows of a long changes list that show at once.
const ROWS_PER_PAGE: usize = 500;

#[path = "repository_combined.rs"]
pub(super) mod combined;
use combined::{CombinedRepository, CombinedRow};

#[path = "repository_worktrees.rs"]
pub(super) mod worktrees;

#[path = "repository_pull_requests.rs"]
mod pull_request_list;
use pull_request_list::PullRequestListView;

#[path = "repository_remote.rs"]
mod remote;

#[path = "repository_images.rs"]
pub(super) mod images;
use images::{ImageKey, ImagePatch, ImagePreview, ImagePreviews, ImageSide, LargeText};

const NO_PATCH: (ImagePatch, Option<&FileDiff>) = (ImagePatch::Comparison, None);

#[derive(Clone, PartialEq, Eq)]
pub(super) struct RepositorySnapshot {
    pub comparison: Comparison,
    pub combined: Option<CombinedRepository>,
    pub checkout: Option<WorktreeRepositorySelection>,
    pub worktree_cursor: Option<Arc<WorktreeWatchCursor>>,
    pub ignore_whitespace: bool,
    pub files: Vec<ChangedFile>,
    pub inventory_ready: bool,
    /// The comparison has more files than `files` holds.
    pub truncated: bool,
    pub expanded: BTreeMap<FilePath, ExpandedRepositoryFile>,
    pub images: ImagePreviews,
    pub selected: Option<FilePath>,
    pub diff: Option<Arc<FileDiff>>,
    pub index_edit: Option<RepositoryIndexEdit>,
    /// A running Stage All or Unstage All.
    pub index_all: Option<IndexEdit>,
    pub discard: Option<RepositoryDiscard>,
    /// A discard from a row of the Changes list.
    pub file_discard: Option<FileDiscard>,
    pub commit: Option<RepositoryCommit>,
    pub branch_mutating: bool,
    pub branch_deletion: Option<Arc<RepositoryBranchDeletion>>,
    pub branch_cleanup: Option<Arc<RepositoryBranchCleanup>>,
    pub branch_cleanup_receipt: Option<BranchCleanupReceipt>,
    pub branch_notice: Option<String>,
    pub branch_error: Option<String>,
    pub stash_mutating: bool,
    pub stash_error: Option<String>,
    pub apply_command: ApplyCommandCopy,
    pub error: Option<String>,
    pub refresh_error: Option<String>,
    pub sources: Option<RepositorySources>,
    pub pull_requests: Arc<PullRequestsScreen>,
    /// The list row whose "Open in Cate" is running.
    pub opening_pull_request: Option<InspectPullRequestRequest>,
    /// The pull request whose changes show.
    pub opened_pull_request: Option<Arc<OpenedPullRequestView>>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct OpenedPullRequestView {
    /// Counts every opening, so that the same one again is a new one.
    pub count: u64,
    pub title: String,
    pub worktree: cate_model::WorktreeId,
}

/// The Display menu's "Copy apply command". The session reads the command and
/// the pane puts each one it receives on the clipboard once.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) enum ApplyCommandCopy {
    #[default]
    Idle,
    Reading,
    Ready(Arc<str>),
    Failed(String),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct RepositoryBranchDeletion {
    pub inventory: Arc<BranchInventory>,
    pub request: DeleteBranchRequest,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct RepositoryBranchCleanup {
    pub inventory: Arc<BranchInventory>,
    pub request: CleanupBranchesRequest,
}

pub(super) fn branch_cleanup_candidates(
    inventory: &BranchInventory,
) -> impl Iterator<Item = &Branch> {
    inventory
        .branches
        .iter()
        .filter(|branch| !branch.remote && inventory.current.as_ref() != Some(&branch.name))
}

fn discardable(kind: ChangeKind) -> bool {
    matches!(
        kind,
        ChangeKind::Modified
            | ChangeKind::TypeChanged
            | ChangeKind::Deleted
            | ChangeKind::Untracked
    )
}

pub(super) fn attached_branch(inventory: &BranchInventory) -> Option<&Branch> {
    let current = inventory.current.as_ref()?;
    let head = inventory.head.as_deref()?;
    inventory
        .branches
        .iter()
        .find(|branch| !branch.remote && &branch.name == current && branch.commit == head)
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct RepositoryCommit {
    pub preparation: Option<Arc<CommitPreparation>>,
    pub draft: String,
    pub busy: bool,
    pub message: Option<String>,
    pub preparation_error: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum ExpandedRepositoryFile {
    Loading,
    Failed,
    Diff(Arc<FileDiff>),
    Combined(Arc<CombinedFileDiff>),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum RepositoryIndexEdit {
    Preparing,
    Ready(Arc<IndexEditPlan>),
    Applying,
    Refused(String),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum RepositoryDiscard {
    Preparing(DiscardRequest, Arc<FileDiff>),
    Confirming(Arc<DiscardPlan>),
    Applying(Arc<DiscardPlan>),
    Refused(String),
}

/// Discards the working changes of one Changes row. Its confirmation stays
/// while other files change; the runtime refuses a plan whose file did.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct FileDiscard {
    /// The row in the Changes list.
    pub key: FilePath,
    pub state: FileDiscardState,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum FileDiscardState {
    Preparing(DiscardRequest),
    Confirming(Arc<DiscardPlan>),
    Applying(Arc<DiscardPlan>),
    Refused(String),
}

/// What the Changes toolbar does with the shown checkout's remote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RemoteOperation {
    Fetch,
    Pull,
    Push,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum RepositorySources {
    History(Arc<HistoryPage>),
    Branches(Arc<BranchInventory>),
    Worktrees(worktrees::WorktreeView),
}

#[derive(PartialEq, Eq)]
pub(super) struct WorkingFileAction {
    pub key: FilePath,
    pub path: FilePath,
    pub worktree_cursor: Option<Arc<WorktreeWatchCursor>>,
    row: ChangedFile,
    combined: Option<Arc<CombinedRow>>,
}

impl Default for RepositorySnapshot {
    fn default() -> Self {
        Self {
            comparison: Comparison::Working,
            combined: None,
            checkout: None,
            worktree_cursor: None,
            ignore_whitespace: false,
            files: Vec::new(),
            inventory_ready: false,
            truncated: false,
            expanded: BTreeMap::new(),
            images: ImagePreviews::new(),
            selected: None,
            diff: None,
            index_edit: None,
            index_all: None,
            discard: None,
            file_discard: None,
            commit: None,
            branch_mutating: false,
            branch_deletion: None,
            branch_cleanup: None,
            branch_cleanup_receipt: None,
            branch_notice: None,
            branch_error: None,
            stash_mutating: false,
            stash_error: None,
            apply_command: ApplyCommandCopy::Idle,
            error: None,
            refresh_error: None,
            sources: None,
            pull_requests: Arc::default(),
            opening_pull_request: None,
            opened_pull_request: None,
        }
    }
}

impl RepositorySnapshot {
    pub(super) fn inventory_notice(&self) -> Option<&'static str> {
        if !self.files.is_empty() {
            return None;
        }
        let status = if self.inventory_ready {
            if self.ignore_whitespace {
                "No changed files when ignoring whitespace"
            } else {
                "No changed files"
            }
        } else if self.error.is_some() {
            "Changed files unavailable"
        } else {
            "Loading changed files…"
        };
        Some(status)
    }

    /// Stage All / Unstage All can start over the displayed Changes rows. The
    /// view enables its button on exactly this and the session accepts on it,
    /// so a press is never dropped silently. A fresh raw inventory is enough:
    /// each row is prepared against the live index when the run applies it.
    pub(super) fn index_all_available(&self, edit: IndexEdit) -> bool {
        self.index_all.is_none()
            && self.inventory_ready
            && !self.ignore_whitespace
            && self.sources.is_none()
            && self.error.is_none()
            && self.refresh_error.is_none()
            && self.combined.as_ref().is_some_and(|combined| {
                combined.rows.values().any(|row| row.action(edit).is_some())
            })
    }

    /// Whether the Changes toolbar can run `operation` now. Pull and Push need
    /// a branch with a commit.
    pub(super) fn remote_available(&self, operation: RemoteOperation) -> bool {
        !self.branch_mutating
            && self.sources.is_none()
            && self.refresh_error.is_none()
            && self.combined.as_ref().is_some_and(|combined| {
                operation == RemoteOperation::Fetch
                    || (combined.head.is_some() && combined.position.branch.is_some())
            })
    }

    /// The Changes rows take an edit: the list is loaded or loading again.
    pub(super) fn file_edit(&self, key: &FilePath, edit: IndexEdit) -> Option<IndexEditRequest> {
        if self.index_all.is_some()
            || self.sources.is_some()
            || self.refresh_error.is_some()
            || self.ignore_whitespace
        {
            return None;
        }
        let row = self.combined.as_ref()?.rows.get(key)?.action(edit)?;
        Some(IndexEditRequest {
            path: row.path.clone(),
            previous_path: row.previous_path.clone(),
            checkout: self.checkout.clone(),
            edit,
        })
    }

    pub(super) fn file_discard_request(&self, key: &FilePath) -> Option<DiscardRequest> {
        if self.sources.is_some() || self.refresh_error.is_some() || self.ignore_whitespace {
            return None;
        }
        let row = self.combined.as_ref()?.rows.get(key)?.working.as_ref()?;
        discardable(row.kind).then(|| DiscardRequest {
            checkout: self.checkout.clone(),
            path: row.path.clone(),
        })
    }

    /// Legacy offers the copy for a settled comparison with files.
    pub(super) fn can_copy_apply_command(&self) -> bool {
        self.apply_command != ApplyCommandCopy::Reading
            && self.inventory_ready
            && !self.files.is_empty()
            && self.sources.is_none()
            && self.error.is_none()
            && self.refresh_error.is_none()
    }

    pub(super) fn working_file_action(&self, key: &FilePath) -> Option<WorkingFileAction> {
        self.working_file_action_for_row(self.files.iter().find(|row| &row.path == key)?)
    }

    fn working_file_action_for_row(&self, row: &ChangedFile) -> Option<WorkingFileAction> {
        if !self.inventory_ready
            || self.sources.is_some()
            || self.error.is_some()
            || self.refresh_error.is_some()
        {
            return None;
        }
        let key = &row.path;
        let combined = if let Some(combined) = &self.combined {
            Some(combined.rows.get(key)?)
        } else {
            if self.comparison != Comparison::Working {
                return None;
            }
            None
        };
        let (path, kind) = combined
            .and_then(|row| row.working.as_ref().or(row.staged.as_ref()))
            .map_or((&row.path, row.kind), |change| (&change.path, change.kind));
        let worktree_cursor = match &self.checkout {
            Some(checkout) => {
                let cursor = self.worktree_cursor.as_ref()?;
                if &cursor.checkout != checkout {
                    return None;
                }
                Some(Arc::clone(cursor))
            }
            None => None,
        };
        (path.is_relative_file() && kind != ChangeKind::Deleted).then(|| WorkingFileAction {
            key: key.clone(),
            path: path.clone(),
            worktree_cursor,
            row: row.clone(),
            combined: combined.cloned(),
        })
    }

    fn visible_index_edit(&self, path: &FilePath) -> Option<(IndexEdit, Option<&FilePath>)> {
        if self.ignore_whitespace
            || self.selected.as_ref() != Some(path)
            || !self.inventory_ready
            || matches!(self.sources, Some(RepositorySources::Worktrees(_)))
        {
            return None;
        }
        let file = self.files.iter().find(|file| &file.path == path)?;
        let edit = match self.comparison {
            Comparison::Working => IndexEdit::Stage,
            Comparison::Staged => IndexEdit::Unstage,
            _ => return None,
        };
        Some((edit, file.previous_path.as_ref()))
    }

    fn ready_index_edit(&self, path: &FilePath) -> Option<&Arc<IndexEditPlan>> {
        let (edit, previous_path) = self.visible_index_edit(path)?;
        match self.index_edit.as_ref()? {
            RepositoryIndexEdit::Ready(plan)
                if &plan.request.path == path
                    && plan.request.previous_path.as_ref() == previous_path
                    && plan.request.edit == edit
                    && plan.request.checkout == self.checkout
                    && self.diff.as_deref() == Some(&plan.diff) =>
            {
                Some(plan)
            }
            _ => None,
        }
    }

    pub(super) fn visible_discard(&self) -> Option<(DiscardRequest, &Arc<FileDiff>)> {
        if !self.inventory_ready
            || self.ignore_whitespace
            || self.sources.is_some()
            || self.error.is_some()
            || self.refresh_error.is_some()
        {
            return None;
        }
        let key = self.selected.as_ref()?;
        let (path, kind, diff) = if let Some(combined) = &self.combined {
            let row = combined.rows.get(key)?.working.as_ref()?;
            (&row.path, row.kind, combined.working.as_ref()?)
        } else {
            if self.comparison != Comparison::Working {
                return None;
            }
            let row = self.files.iter().find(|row| &row.path == key)?;
            (&row.path, row.kind, self.diff.as_ref()?)
        };
        // Git lists the file as changed, so its sides can look alike: they
        // leave out the mode and the content of links and large files.
        if !discardable(kind) {
            return None;
        }
        Some((
            DiscardRequest {
                checkout: self.checkout.clone(),
                path: path.clone(),
            },
            diff,
        ))
    }
}

pub(super) enum RepositoryAction {
    Compare(Comparison),
    CompareCombined,
    SelectCombined {
        checkout: Option<WorktreeRepositorySelection>,
        key: FilePath,
        row: Arc<CombinedRow>,
    },
    History,
    Branches,
    FetchRemote {
        checkout: Option<WorktreeRepositorySelection>,
        inventory: Arc<BranchInventory>,
    },
    PullFastForward {
        checkout: Option<WorktreeRepositorySelection>,
        inventory: Arc<BranchInventory>,
    },
    PushBranch {
        checkout: Option<WorktreeRepositorySelection>,
        inventory: Arc<BranchInventory>,
    },
    /// Fetch, Pull or Push from the Changes list.
    ChangesRemote {
        checkout: Option<WorktreeRepositorySelection>,
        operation: RemoteOperation,
    },
    /// Stage or unstage one row of the Changes list.
    IndexFile {
        key: FilePath,
        edit: IndexEdit,
    },
    DiscardFile(FilePath),
    ConfirmFileDiscard(Arc<DiscardPlan>),
    DismissFileDiscard,
    /// The commit card's stash and pop of the shown checkout.
    Stash {
        checkout: Option<WorktreeRepositorySelection>,
        operation: StashOperation,
    },
    CreateBranch {
        checkout: Option<WorktreeRepositorySelection>,
        inventory: Arc<BranchInventory>,
        name: String,
    },
    SwitchBranch {
        checkout: Option<WorktreeRepositorySelection>,
        inventory: Arc<BranchInventory>,
        target: Branch,
    },
    PrepareBranchDeletion {
        checkout: Option<WorktreeRepositorySelection>,
        inventory: Arc<BranchInventory>,
        target: Branch,
    },
    ConfirmBranchDeletion(Arc<RepositoryBranchDeletion>),
    CancelBranchDeletion(Arc<RepositoryBranchDeletion>),
    PrepareBranchCleanup {
        checkout: Option<WorktreeRepositorySelection>,
        inventory: Arc<BranchInventory>,
    },
    ConfirmBranchCleanup(Arc<RepositoryBranchCleanup>),
    CancelBranchCleanup(Arc<RepositoryBranchCleanup>),
    Worktrees,
    ReviewWorktree(Box<LinkedWorktree>),
    ReviewPrimary,
    PreparePullRequestCheckout,
    PullRequests(PullRequestsIntent),
    /// The list's "Open in Cate": checks the pull request out, or shows the
    /// checkout it already has.
    OpenPullRequest(InspectPullRequestRequest),
    InspectPullRequest(InspectPullRequestRequest),
    CheckoutPullRequest(CheckoutPullRequestRequest),
    DismissPullRequestCheckout,
    CompareCommit {
        checkout: Option<WorktreeRepositorySelection>,
        history: Arc<HistoryPage>,
        hash: String,
    },
    CompareBranch {
        checkout: Option<WorktreeRepositorySelection>,
        inventory: Arc<BranchInventory>,
        name: FilePath,
    },
    SetIgnoreWhitespace(bool),
    Select(FilePath),
    FocusFile(FilePath),
    CollapseAll,
    CopyApplyCommand,
    OpenWorkingFile(WorkingFileAction),
    ApplyIndexEdit(Arc<IndexEditPlan>),
    /// Stage All / Unstage All over the displayed Changes rows.
    IndexAll(IndexEdit),
    RetryIndexEdit,
    RetryCombinedIndexEdit(IndexEdit),
    PrepareDiscard(DiscardRequest, Arc<FileDiff>),
    ConfirmDiscard(Arc<DiscardPlan>),
    CancelDiscard(Arc<DiscardPlan>),
    CommitDraft {
        checkout: Option<WorktreeRepositorySelection>,
        value: String,
    },
    CreateCommit {
        preparation: Arc<CommitPreparation>,
        message: String,
    },
    Retry,
}

/// The Repository overlay's views (legacy `RepositoryTab`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RepositoryTab {
    #[default]
    SourceControl,
    PullRequests,
}

pub(super) struct RepositoryPane {
    snapshot: Arc<RepositorySnapshot>,
    on_action: Box<dyn Fn(RepositoryAction)>,
    tab: RepositoryTab,
    diff_views: BTreeMap<FilePath, [Option<RepositoryDiffView>; 2]>,
    /// The large diffs a person asked for.
    loaded_diffs: BTreeSet<ImageKey>,
    diff_scroll: ScrollHandle,
    /// How many files of a long list show.
    shown_files: usize,
    diff_mode: DiffMode,
    word_diff: bool,
    wrap_diff: bool,
    diff_context: DiffContext,
    pull_request_url: Option<Entity<InputState>>,
    pull_requests: PullRequestListView,
    /// The remote picked in the header.
    remote: Option<FilePath>,
    commit_input: Option<RepositoryCommitInput>,
    branch_input: Option<RepositoryBranchInput>,
}

struct RepositoryBranchInput {
    checkout: Option<WorktreeRepositorySelection>,
    inventory: Arc<BranchInventory>,
    input: Entity<InputState>,
}

struct RepositoryCommitInput {
    checkout: Option<WorktreeRepositorySelection>,
    input: Entity<TextareaState>,
    observed_draft: String,
    rendered_preparation: Option<Arc<CommitPreparation>>,
}

struct RepositoryDiffView {
    source: FileDiff,
    /// The text the source leaves out, once it is here.
    large: Option<Arc<LargeText>>,
    /// The diff waits for "Load large diff".
    deferred: bool,
    state: Result<Option<Entity<DiffState>>, &'static str>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum DiffContext {
    #[default]
    Surrounding,
    Full,
}

impl DiffContext {
    fn lines(self) -> Option<usize> {
        match self {
            Self::Surrounding => Some(3),
            Self::Full => None,
        }
    }
}

impl RepositoryPane {
    /// The pane on `tab`. Pull Requests holds the pull request checkout,
    /// which the worktree inventory backs, so it asks for that inventory.
    pub fn new(
        snapshot: Arc<RepositorySnapshot>,
        tab: RepositoryTab,
        on_action: impl Fn(RepositoryAction) + 'static,
    ) -> Self {
        if tab == RepositoryTab::PullRequests {
            on_action(RepositoryAction::Worktrees);
            on_action(RepositoryAction::PullRequests(PullRequestsIntent::Show));
        } else {
            on_action(RepositoryAction::PullRequests(PullRequestsIntent::Remotes));
        }
        Self {
            snapshot,
            on_action: Box::new(on_action),
            tab,
            diff_views: BTreeMap::new(),
            loaded_diffs: BTreeSet::new(),
            diff_scroll: ScrollHandle::new(),
            shown_files: ROWS_PER_PAGE,
            diff_mode: DiffMode::Split,
            word_diff: true,
            wrap_diff: false,
            diff_context: DiffContext::default(),
            pull_request_url: None,
            pull_requests: PullRequestListView::default(),
            remote: None,
            commit_input: None,
            branch_input: None,
        }
    }

    pub fn opened_pull_request(&self) -> Option<&Arc<OpenedPullRequestView>> {
        self.snapshot.opened_pull_request.as_ref()
    }

    /// Shows `tab`, asking for what it lists.
    pub fn select_tab(&mut self, tab: RepositoryTab, cx: &mut Context<Self>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        (self.on_action)(match tab {
            RepositoryTab::SourceControl => RepositoryAction::CompareCombined,
            RepositoryTab::PullRequests => RepositoryAction::Worktrees,
        });
        if tab == RepositoryTab::PullRequests {
            (self.on_action)(RepositoryAction::PullRequests(PullRequestsIntent::Show));
        }
        cx.notify();
    }

    /// The view tabs (legacy "Repository views"): Source Control shows the
    /// changes, Pull Requests the pull request checkout.
    fn tabs(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let tab = |id: &'static str, label: &'static str, glyph: Glyph, target: RepositoryTab| {
            bind_button_action(
                Button::new(id)
                    .ghost()
                    .icon(design::icon(glyph))
                    .label(label)
                    .selected(self.tab == target),
                cx,
                move |view: &mut Self, _, cx| {
                    cx.stop_propagation();
                    view.select_tab(target, cx);
                },
            )
        };
        div()
            .id("repository-views")
            .role(Role::Group)
            .aria_label("Repository views")
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_4()
            .pb_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(tab(
                "repository-tab-changes",
                "Source Control",
                Glyph::GitBranch,
                RepositoryTab::SourceControl,
            ))
            .child(tab(
                "repository-tab-pull-requests",
                "Pull Requests",
                Glyph::GitPullRequest,
                RepositoryTab::PullRequests,
            ))
    }

    pub fn update_snapshot(&mut self, snapshot: Arc<RepositorySnapshot>, cx: &mut Context<Self>) {
        if Arc::ptr_eq(&self.snapshot, &snapshot) {
            return;
        }
        let scope_changed = self.snapshot.combined.is_some() != snapshot.combined.is_some()
            || self.snapshot.comparison != snapshot.comparison
            || self.snapshot.checkout != snapshot.checkout
            || self.snapshot.ignore_whitespace != snapshot.ignore_whitespace;
        if scope_changed {
            self.diff_views.clear();
            self.loaded_diffs.clear();
        }
        if scope_changed {
            self.diff_scroll.set_offset(point(px(0.0), px(0.0)));
            self.shown_files = ROWS_PER_PAGE;
        }
        if let Some(command) = copied_command(&self.snapshot.apply_command, &snapshot.apply_command)
        {
            cx.write_to_clipboard(ClipboardItem::new_string(command.to_string()));
        }
        // "Open in Cate" ends by showing the checkout's Changes.
        if self.tab == RepositoryTab::PullRequests
            && self.snapshot.sources.is_some()
            && snapshot.sources.is_none()
            && snapshot.checkout.is_some()
        {
            self.tab = RepositoryTab::SourceControl;
        }
        self.snapshot = snapshot;
        cx.notify();
    }

    fn sync_commit_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.snapshot.commit else {
            self.commit_input = None;
            return;
        };
        let checkout = &self.snapshot.checkout;
        if let Some(mounted) = &mut self.commit_input
            && &mounted.checkout == checkout
        {
            if mounted.observed_draft != form.draft {
                // Acknowledgments can arrive after further typing. Apply a
                // reset only while the local input still matches the old draft.
                if mounted.input.read(cx).value().as_ref() == mounted.observed_draft.as_str() {
                    mounted.input.update(cx, |input, cx| {
                        input.set_value(form.draft.clone(), window, cx);
                    });
                }
                mounted.observed_draft.clone_from(&form.draft);
            }
            return;
        }
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Commit message")
                .default_value(form.draft.clone())
                .auto_grow(2, 4)
        });
        cx.subscribe(&input, |view, input, event, cx| {
            let Some(mounted) = view.commit_input.as_ref().filter(|mounted| {
                mounted.input == input && mounted.checkout == view.snapshot.checkout
            }) else {
                return;
            };
            match event {
                InputEvent::Change
                    if view.snapshot.commit.as_ref().is_some_and(|form| !form.busy) =>
                {
                    let draft = input.read(cx).value();
                    if commit_draft_problem(draft.as_ref()).is_none() {
                        (view.on_action)(RepositoryAction::CommitDraft {
                            checkout: mounted.checkout.clone(),
                            value: draft.to_string(),
                        });
                    }
                    cx.notify();
                }
                InputEvent::PressEnter {
                    secondary: true, ..
                } => {
                    if let Some(rendered) = &mounted.rendered_preparation {
                        view.submit_commit_draft(rendered, cx);
                    }
                }
                _ => {}
            }
        })
        .detach();
        self.commit_input = Some(RepositoryCommitInput {
            checkout: checkout.clone(),
            input,
            observed_draft: form.draft.clone(),
            rendered_preparation: None,
        });
    }

    fn sync_branch_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(RepositorySources::Branches(inventory)) = &self.snapshot.sources else {
            self.branch_input = None;
            return;
        };
        if !inventory.repository_present
            || (inventory.head.is_none() && inventory.current.is_none())
        {
            self.branch_input = None;
            return;
        }
        let checkout = &self.snapshot.checkout;
        if self.branch_input.as_ref().is_some_and(|form| {
            &form.checkout == checkout && Arc::ptr_eq(&form.inventory, inventory)
        }) {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Branch name"));
        cx.subscribe(&input, |view, input, event, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter {
                secondary: false, ..
            } => view.submit_branch(&input, cx),
            _ => {}
        })
        .detach();
        self.branch_input = Some(RepositoryBranchInput {
            checkout: checkout.clone(),
            inventory: Arc::clone(inventory),
            input,
        });
    }

    fn submit_branch(&self, input: &Entity<InputState>, cx: &Context<Self>) {
        let Some(form) = &self.branch_input else {
            return;
        };
        let name = input.read(cx).value();
        let name = name.trim();
        if !self.snapshot.branch_mutating
            && self.snapshot.refresh_error.is_none()
            && form.input == *input
            && form.checkout == self.snapshot.checkout
            && matches!(&self.snapshot.sources, Some(RepositorySources::Branches(current))
                if Arc::ptr_eq(current, &form.inventory))
            && valid_branch_name(name)
        {
            (self.on_action)(RepositoryAction::CreateBranch {
                checkout: form.checkout.clone(),
                inventory: Arc::clone(&form.inventory),
                name: name.to_owned(),
            });
        }
    }

    fn branch_form(&self, cx: &Context<Self>) -> Option<Div> {
        let form = self.branch_input.as_ref()?;
        let input = form.input.clone();
        let remote_checkout = form.checkout.clone();
        let remote_inventory = Arc::clone(&form.inventory);
        let remote_disabled = self.snapshot.branch_mutating
            || self.snapshot.branch_deletion.is_some()
            || self.snapshot.branch_cleanup.is_some()
            || self.snapshot.refresh_error.is_some();
        let branch_remote_disabled = remote_disabled || attached_branch(&form.inventory).is_none();
        let fetch = bind_button_action(
            Button::new("repository-remote-fetch")
                .label("Fetch")
                .disabled(remote_disabled),
            cx,
            move |view, _, cx| {
                (view.on_action)(RepositoryAction::FetchRemote {
                    checkout: remote_checkout.clone(),
                    inventory: Arc::clone(&remote_inventory),
                });
                cx.stop_propagation();
            },
        );
        let pull = {
            let checkout = form.checkout.clone();
            let inventory = Arc::clone(&form.inventory);
            bind_button_action(
                Button::new("repository-remote-pull-fast-forward")
                    .label("Pull")
                    .disabled(branch_remote_disabled),
                cx,
                move |view, _, cx| {
                    (view.on_action)(RepositoryAction::PullFastForward {
                        checkout: checkout.clone(),
                        inventory: Arc::clone(&inventory),
                    });
                    cx.stop_propagation();
                },
            )
        };
        let push = {
            let checkout = form.checkout.clone();
            let inventory = Arc::clone(&form.inventory);
            bind_button_action(
                Button::new("repository-remote-push")
                    .label("Push")
                    .disabled(branch_remote_disabled),
                cx,
                move |view, _, cx| {
                    (view.on_action)(RepositoryAction::PushBranch {
                        checkout: checkout.clone(),
                        inventory: Arc::clone(&inventory),
                    });
                    cx.stop_propagation();
                },
            )
        };
        let cleanup = branch_cleanup_candidates(&form.inventory).next().map(|_| {
            let checkout = form.checkout.clone();
            let inventory = Arc::clone(&form.inventory);
            bind_button_action(
                Button::new("repository-branch-cleanup")
                    .label("Clean Up Merged Branches")
                    .disabled(
                        self.snapshot.branch_mutating
                            || self.snapshot.branch_deletion.is_some()
                            || self.snapshot.branch_cleanup.is_some()
                            || self.snapshot.refresh_error.is_some(),
                    ),
                cx,
                move |view, _, cx| {
                    (view.on_action)(RepositoryAction::PrepareBranchCleanup {
                        checkout: checkout.clone(),
                        inventory: Arc::clone(&inventory),
                    });
                    cx.stop_propagation();
                },
            )
        });
        let cleanup_status = self
            .snapshot
            .branch_cleanup_receipt
            .as_ref()
            .map(|receipt| {
                let BranchCleanupReceipt {
                    deleted,
                    kept,
                    unconfirmed,
                } = receipt;
                if *unconfirmed == 0 {
                    format!("Deleted {deleted}, kept {kept}.")
                } else {
                    format!("Deleted {deleted}, kept {kept}, unconfirmed {unconfirmed}.")
                }
            });
        let disabled = self.snapshot.branch_mutating
            || self.snapshot.refresh_error.is_some()
            || !valid_branch_name(input.read(cx).value().trim());
        let button = Button::new("repository-create-branch")
            .label(if self.snapshot.branch_mutating {
                "Updating branches…"
            } else {
                "Create and Switch"
            })
            .disabled(disabled);
        Some(
            div()
                .flex()
                .flex_none()
                .flex_col()
                .gap_1()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div().min_w_0().flex_1().child(
                                Input::new(&input)
                                    .id("repository-branch-name")
                                    .aria_label("Branch name"),
                            ),
                        )
                        .child(bind_button_action(button, cx, move |view, _, cx| {
                            view.submit_branch(&input, cx);
                            cx.stop_propagation();
                        })),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(fetch)
                        .child(pull)
                        .child(push)
                        .when_some(cleanup, |row, button| row.child(button)),
                )
                .when_some(cleanup_status, |form, status| {
                    form.child(div().text_sm().child(status))
                })
                .when_some(self.snapshot.branch_notice.clone(), |form, notice| {
                    form.child(div().text_sm().child(notice))
                })
                .when_some(self.snapshot.branch_error.clone(), |form, error| {
                    form.child(div().text_sm().child(error))
                }),
        )
    }

    fn branch_deletion_confirmation(&self, cx: &Context<Self>) -> Option<Div> {
        let deletion = self.snapshot.branch_deletion.as_ref()?;
        let Some(RepositorySources::Branches(inventory)) = &self.snapshot.sources else {
            return None;
        };
        if !Arc::ptr_eq(&deletion.inventory, inventory) {
            return None;
        }
        let name = file_path_label(&deletion.request.target.name);
        let name = name.strip_prefix("refs/heads/").unwrap_or(&name);
        let cancel = Arc::clone(deletion);
        let confirm = Arc::clone(deletion);
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .child(format!("Delete branch {name}?")),
                )
                .child(bind_button_action(
                    Button::new("repository-branch-delete-cancel").label("Cancel"),
                    cx,
                    move |view, _, cx| {
                        (view.on_action)(RepositoryAction::CancelBranchDeletion(Arc::clone(
                            &cancel,
                        )));
                        cx.stop_propagation();
                    },
                ))
                .child(bind_button_action(
                    Button::new("repository-branch-delete-confirm")
                        .label("Confirm Delete")
                        .accessibility_label(format!("Confirm deletion of branch {name}"))
                        .disabled(self.snapshot.refresh_error.is_some()),
                    cx,
                    move |view, _, cx| {
                        (view.on_action)(RepositoryAction::ConfirmBranchDeletion(Arc::clone(
                            &confirm,
                        )));
                        cx.stop_propagation();
                    },
                )),
        )
    }

    fn branch_cleanup_confirmation(&self, cx: &Context<Self>) -> Option<Div> {
        let cleanup = self.snapshot.branch_cleanup.as_ref()?;
        let Some(RepositorySources::Branches(inventory)) = &self.snapshot.sources else {
            return None;
        };
        if !Arc::ptr_eq(&cleanup.inventory, inventory) {
            return None;
        }
        let count = cleanup.request.targets.len();
        let noun = if count == 1 { "branch" } else { "branches" };
        let message = format!(
            "Clean up {count} local {noun}? Git checks each branch against its upstream or the primary checkout and keeps branches in use."
        );
        let cancel = Arc::clone(cleanup);
        let confirm = Arc::clone(cleanup);
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(div().flex_1().text_sm().child(message))
                .child(bind_button_action(
                    Button::new("repository-branch-cleanup-cancel").label("Cancel"),
                    cx,
                    move |view, _, cx| {
                        (view.on_action)(RepositoryAction::CancelBranchCleanup(Arc::clone(
                            &cancel,
                        )));
                        cx.stop_propagation();
                    },
                ))
                .child(bind_button_action(
                    Button::new("repository-branch-cleanup-confirm")
                        .label("Confirm Cleanup")
                        .disabled(self.snapshot.refresh_error.is_some()),
                    cx,
                    move |view, _, cx| {
                        (view.on_action)(RepositoryAction::ConfirmBranchCleanup(Arc::clone(
                            &confirm,
                        )));
                        cx.stop_propagation();
                    },
                )),
        )
    }

    fn current_commit_preparation(&self, message: &str) -> Option<&Arc<CommitPreparation>> {
        let form = self.snapshot.commit.as_ref()?;
        let preparation = form.preparation.as_ref()?;
        (!form.busy
            && form.draft == message
            && valid_commit_message(message)
            && preparation.checkout == self.snapshot.checkout
            && preparation.ready())
        .then_some(preparation)
    }

    fn submit_commit_draft(&self, rendered: &Arc<CommitPreparation>, cx: &Context<Self>) {
        let Some(mounted) = &self.commit_input else {
            return;
        };
        let message = mounted.input.read(cx).value();
        if mounted.checkout == self.snapshot.checkout
            && self
                .current_commit_preparation(message.as_ref())
                .is_some_and(|current| Arc::ptr_eq(current, rendered))
        {
            (self.on_action)(RepositoryAction::CreateCommit {
                preparation: Arc::clone(rendered),
                message: message.to_string(),
            });
        }
    }

    /// Legacy "Stage all" / "Unstage all" over the Changes rows.
    fn index_all_buttons(&self, committing: bool, cx: &Context<Self>) -> Option<Div> {
        self.snapshot.combined.as_ref()?;
        let running = self.snapshot.index_all;
        let buttons = [
            (IndexEdit::Stage, "Stage All", "Staging…"),
            (IndexEdit::Unstage, "Unstage All", "Unstaging…"),
        ]
        .map(|(edit, label, busy)| {
            let available = self.snapshot.index_all_available(edit);
            bind_button_action(
                Button::new(format!("repository-index-all-{label}"))
                    .ghost()
                    .small()
                    .label(if running == Some(edit) { busy } else { label })
                    .accessibility_label(label)
                    .disabled(!available || committing),
                cx,
                move |view, _, cx| {
                    (view.on_action)(RepositoryAction::IndexAll(edit));
                    cx.stop_propagation();
                },
            )
        });
        Some(div().flex().gap_1().children(buttons))
    }

    fn commit_form(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let input = self.commit_input.as_ref()?.input.clone();
        let form = self.snapshot.commit.as_ref()?;
        let draft = input.read(cx).value();
        let rendered_preparation = self.current_commit_preparation(draft.as_ref()).cloned();
        self.commit_input
            .as_mut()?
            .rendered_preparation
            .clone_from(&rendered_preparation);
        let prepared = form.preparation.as_ref();
        let count = match prepared.map(|prepared| prepared.staged_files) {
            Some(0) if prepared.is_some_and(|prepared| prepared.merging) => {
                "Merge without changes".into()
            }
            Some(0) => "No staged files".into(),
            Some(1) => "1 staged file".into(),
            Some(count) => format!("{count} staged files"),
            None => String::new(),
        };
        let (border, muted) = (cx.theme().border, cx.theme().muted_foreground);
        let index_all = self.index_all_buttons(form.busy, cx);
        let stash_disabled = form.busy
            || self.snapshot.stash_mutating
            || self.snapshot.error.is_some()
            || self.snapshot.refresh_error.is_some();
        let stash = [
            (
                "repository-stash-save",
                Glyph::Inbox,
                "Stash changes",
                StashOperation::Save { message: None },
            ),
            (
                "repository-stash-pop",
                Glyph::ArrowUp,
                "Pop latest stash",
                StashOperation::Pop,
            ),
        ]
        .map(|(id, glyph, label, operation)| {
            let checkout = self.snapshot.checkout.clone();
            bind_button_action(
                design::icon_button(id, glyph, label).disabled(stash_disabled),
                cx,
                move |view, _, cx| {
                    (view.on_action)(RepositoryAction::Stash {
                        checkout: checkout.clone(),
                        operation: operation.clone(),
                    });
                    cx.stop_propagation();
                },
            )
        });
        Some(
            div()
                .flex()
                .flex_none()
                .flex_col()
                .gap_1()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(border)
                .when_some(index_all, |composer, buttons| composer.child(buttons))
                .child(
                    div()
                        .flex()
                        .items_end()
                        .gap_2()
                        .child(
                            div().flex_1().min_w_0().child(
                                Textarea::new(&input)
                                    .aria_label("Commit message")
                                    .readonly(form.busy),
                            ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .flex_col()
                                .items_end()
                                .gap_1()
                                .when(!count.is_empty(), |actions| {
                                    actions.child(div().text_sm().text_color(muted).child(count))
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .child(bind_button_action(
                                            Button::new("repository-create-commit")
                                                .label(if form.busy {
                                                    "Committing…"
                                                } else {
                                                    "Commit"
                                                })
                                                .accessibility_label("Commit")
                                                .disabled(rendered_preparation.is_none()),
                                            cx,
                                            move |view, _, cx| {
                                                if let Some(rendered) = &rendered_preparation {
                                                    view.submit_commit_draft(rendered, cx);
                                                }
                                                cx.stop_propagation();
                                            },
                                        ))
                                        .children(stash),
                                ),
                        ),
                )
                .when_some(
                    commit_draft_problem(draft.as_ref())
                        .map(str::to_owned)
                        .or_else(|| form.message.clone()),
                    |composer, message| {
                        composer.child(
                            div()
                                .id("repository-commit-status")
                                .role(Role::Label)
                                .aria_label(message.clone())
                                .text_sm()
                                .child(message),
                        )
                    },
                )
                .when_some(form.preparation_error.clone(), |composer, message| {
                    composer.child(
                        div()
                            .id("repository-commit-preview-error")
                            .role(Role::Label)
                            .aria_label(message.clone())
                            .text_sm()
                            .child(message),
                    )
                })
                .when_some(self.snapshot.stash_error.clone(), |composer, message| {
                    composer.child(
                        div()
                            .id("repository-stash-status")
                            .role(Role::Label)
                            .aria_label(message.clone())
                            .text_sm()
                            .child(message),
                    )
                }),
        )
    }

    fn comparison_button(
        &self,
        id: &'static str,
        label: &'static str,
        comparison: Comparison,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .label(label)
            .selected(
                self.snapshot.combined.is_none()
                    && self.snapshot.comparison == comparison
                    && !matches!(self.snapshot.sources, Some(RepositorySources::Worktrees(_))),
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                (view.on_action)(RepositoryAction::Compare(comparison.clone()));
                cx.stop_propagation();
            }))
    }

    fn sources(&self, cx: &Context<Self>) -> Option<Div> {
        let border = cx.theme().border;
        let mut rows = div()
            .id("repository-comparison-sources")
            .max_h(ui_px(164.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        match self.snapshot.sources.as_ref()? {
            RepositorySources::History(history) => {
                for commit in &history.commits {
                    let hash = commit.hash.clone();
                    let short = hash.chars().take(12).collect::<String>();
                    let button = Button::new(format!("repository-commit-{hash}"))
                        .accessibility_label(commit.title.clone())
                        .w_full()
                        .child(
                            div()
                                .flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(div().min_w_0().truncate().child(commit.title.clone()))
                                .child(div().flex_none().text_xs().child(short)),
                        );
                    rows = rows.child(if commit.shallow {
                        button.disabled(true)
                    } else {
                        let checkout = self.snapshot.checkout.clone();
                        let history = Arc::clone(history);
                        bind_button_action(button, cx, move |view, _, cx| {
                            (view.on_action)(RepositoryAction::CompareCommit {
                                checkout: checkout.clone(),
                                history: Arc::clone(&history),
                                hash: hash.clone(),
                            });
                            cx.stop_propagation();
                        })
                    });
                }
                if history.commits.is_empty() {
                    rows = rows.child("No commits");
                }
            }
            RepositorySources::Branches(inventory) => {
                let unborn = inventory
                    .current
                    .as_ref()
                    .filter(|_| inventory.head.is_none());
                if let Some(current) = unborn {
                    let current = file_path_label(current);
                    let name = current.strip_prefix("refs/heads/").unwrap_or(&current);
                    rows = rows.child(div().text_sm().child(format!("{name} (no commits yet)")));
                }
                for branch in &inventory.branches {
                    let is_current = inventory.current.as_ref() == Some(&branch.name);
                    let checkout = self.snapshot.checkout.clone();
                    let name = branch.name.clone();
                    let ref_label = file_path_label(&name);
                    let label = ref_label
                        .strip_prefix("refs/heads/")
                        .or_else(|| ref_label.strip_prefix("refs/remotes/"))
                        .unwrap_or(&ref_label);
                    let compare = Button::new(format!("repository-branch-{name:?}"))
                        .label(label.to_owned())
                        .w_full();
                    let compare = if inventory
                        .head
                        .as_ref()
                        .is_none_or(|head| head == &branch.commit)
                    {
                        compare.disabled(true)
                    } else {
                        let checkout = checkout.clone();
                        let inventory = Arc::clone(inventory);
                        let name = name.clone();
                        bind_button_action(compare, cx, move |view, _, cx| {
                            (view.on_action)(RepositoryAction::CompareBranch {
                                checkout: checkout.clone(),
                                inventory: Arc::clone(&inventory),
                                name: name.clone(),
                            });
                            cx.stop_propagation();
                        })
                    };
                    let switch = {
                        let checkout = checkout.clone();
                        let inventory = Arc::clone(inventory);
                        let target = branch.clone();
                        bind_button_action(
                            Button::new(format!("repository-switch-branch-{name:?}"))
                                .label("Switch")
                                .accessibility_label(format!("Switch to {ref_label}"))
                                .disabled(
                                    self.snapshot.branch_mutating
                                        || self.snapshot.refresh_error.is_some(),
                                ),
                            cx,
                            move |view, _, cx| {
                                (view.on_action)(RepositoryAction::SwitchBranch {
                                    checkout: checkout.clone(),
                                    inventory: Arc::clone(&inventory),
                                    target: target.clone(),
                                });
                                cx.stop_propagation();
                            },
                        )
                    };
                    let delete = (!is_current && !branch.remote).then(|| {
                        let checkout = checkout.clone();
                        let inventory = Arc::clone(inventory);
                        let target = branch.clone();
                        bind_button_action(
                            Button::new(format!("repository-delete-branch-{name:?}"))
                                .label("Delete")
                                .accessibility_label(format!("Delete branch {label}"))
                                .disabled(
                                    self.snapshot.branch_mutating
                                        || self.snapshot.branch_deletion.is_some()
                                        || self.snapshot.branch_cleanup.is_some()
                                        || self.snapshot.refresh_error.is_some(),
                                ),
                            cx,
                            move |view, _, cx| {
                                (view.on_action)(RepositoryAction::PrepareBranchDeletion {
                                    checkout: checkout.clone(),
                                    inventory: Arc::clone(&inventory),
                                    target: target.clone(),
                                });
                                cx.stop_propagation();
                            },
                        )
                    });
                    rows = rows.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(compare))
                            .when(is_current, |row| {
                                row.child(div().flex_none().text_xs().child("Current"))
                            })
                            .when(!is_current, |row| {
                                row.child(div().flex_none().child(switch))
                            })
                            .when_some(delete, |row, delete| {
                                row.child(div().flex_none().child(delete))
                            }),
                    );
                }
                if inventory.branches.is_empty() && unborn.is_none() {
                    rows = rows.child("No branches");
                }
            }
            RepositorySources::Worktrees(_) => return None,
        }
        Some(
            div()
                .flex_none()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(border)
                .child(rows),
        )
    }

    /// Legacy single-column changes: each file row, then its diff inline
    /// while it is expanded.
    fn changes(&self, cx: &mut Context<Self>) -> Div {
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let shown = self.shown_files;
        let hidden = self.snapshot.files.len().saturating_sub(shown);
        let rows = self.snapshot.files.iter().take(shown).map(|file| {
            let combined = self.snapshot.combined.as_ref();
            let row = combined
                .and_then(|combined| combined.rows.get(&file.path))
                .cloned();
            let net = combined.and_then(|combined| combined.inventory_net.get(&file.path));
            let label = row
                .as_ref()
                .map_or_else(|| file_path_label(&file.path), |row| row.label());
            let details = row
                .as_ref()
                .map_or_else(|| change_label(file.kind), |row| row.area_label());
            let tooltip = net.map(|net| {
                format!(
                    "{details}. Net changes +{} −{}",
                    net.additions, net.deletions
                )
            });
            let badge = change_badge(row.as_deref(), file.kind);
            let counts = net.map(|net| (net.additions, net.deletions));
            let path = file.path.clone();
            let checkout = self.snapshot.checkout.clone();
            let open = self.open_working_file_button(file, cx);
            let expanded = self.snapshot.expanded.contains_key(&path);
            let select = bind_button_action(
                Button::new(format!("repository-file-{path:?}"))
                    .ghost()
                    .small()
                    .w_full()
                    .accessibility_label(label.clone())
                    .when_some(tooltip, |button, tooltip| button.tooltip(tooltip))
                    .selected(expanded)
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        design::icon(if expanded {
                                            Glyph::ChevronDown
                                        } else {
                                            Glyph::ChevronRight
                                        })
                                        .small()
                                        .flex_none()
                                        .text_color(muted),
                                    )
                                    .child(div().min_w_0().text_ellipsis_middle().child(label)),
                            )
                            .when_some(badge, |row, badge| {
                                let conflict = file.kind == ChangeKind::Conflicted;
                                row.child(
                                    div()
                                        .id("repository-file-badge")
                                        .role(Role::Label)
                                        .aria_label(badge)
                                        .flex_none()
                                        .px_1()
                                        .rounded_sm()
                                        .bg(cx.theme().secondary)
                                        .text_xs()
                                        .text_color(if conflict {
                                            cx.theme().warning
                                        } else {
                                            muted
                                        })
                                        .child(badge),
                                )
                            })
                            .when_some(counts, |row, (additions, deletions)| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .gap_1()
                                        .text_xs()
                                        .child(
                                            div()
                                                .text_color(cx.theme().success)
                                                .child(format!("+{additions}")),
                                        )
                                        .child(
                                            div()
                                                .text_color(cx.theme().danger)
                                                .child(format!("−{deletions}")),
                                        ),
                                )
                            }),
                    ),
                cx,
                move |view, _, cx| {
                    let action = match &row {
                        Some(row) => RepositoryAction::SelectCombined {
                            checkout: checkout.clone(),
                            key: path.clone(),
                            row: Arc::clone(row),
                        },
                        None => RepositoryAction::Select(path.clone()),
                    };
                    (view.on_action)(action);
                    cx.stop_propagation();
                },
            );
            let inline = self.snapshot.expanded.get(&file.path).map(|expanded| {
                let focus = file.path.clone();
                let focused = self.snapshot.selected.as_ref() == Some(&file.path);
                div()
                    .id(format!("repository-expanded-{:?}", file.path))
                    .h(ui_px(420.0))
                    .flex_none()
                    .min_w_0()
                    .flex()
                    .mx_1()
                    .mb_1()
                    .border_1()
                    .rounded_md()
                    .border_color(border)
                    .overflow_hidden()
                    // Working in a diff focuses it, which shows its index actions.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _, _| {
                            if view.snapshot.selected.as_ref() != Some(&focus) {
                                (view.on_action)(RepositoryAction::FocusFile(focus.clone()));
                            }
                        }),
                    )
                    // Accessibility focuses an unfocused diff the same way.
                    .when(!focused, |diff| {
                        let view = cx.entity().downgrade();
                        let focus = file.path.clone();
                        diff.role(Role::Button)
                            .aria_label(format!("Focus {}", file_path_label(&file.path)))
                            .on_a11y_action(AccessibleAction::Click, move |_, _, app| {
                                let _ = view.update(app, |view, _| {
                                    if view.snapshot.selected.as_ref() != Some(&focus) {
                                        (view.on_action)(RepositoryAction::FocusFile(
                                            focus.clone(),
                                        ));
                                    }
                                });
                            })
                    })
                    .child(self.expanded_diff(&file.path, expanded, cx))
            });
            div()
                .flex()
                .flex_col()
                .flex_none()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_1()
                        .child(div().flex_1().min_w_0().child(select))
                        .children(open)
                        .children(self.file_actions(&file.path, cx)),
                )
                .children(self.file_discard_prompt(&file.path, cx))
                .children(inline)
        });
        let rows: Vec<_> = rows.collect();
        let mut files_view = div()
            .id("repository-files")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.diff_scroll)
            .py_1()
            .flex()
            .flex_col()
            .children(rows);
        if hidden > 0 {
            files_view = files_view.child(
                div()
                    .flex()
                    .justify_center()
                    .p_2()
                    .child(bind_button_action(
                        Button::new("repository-more-files")
                            .ghost()
                            .small()
                            .label(format!("Show more files ({hidden} hidden)")),
                        cx,
                        move |view, _, cx| {
                            view.shown_files = shown + ROWS_PER_PAGE;
                            cx.stop_propagation();
                            cx.notify();
                        },
                    )),
            );
        }
        if self.snapshot.truncated {
            let notice = format!(
                "Only the first {} changed files are listed.",
                self.snapshot.files.len()
            );
            files_view = files_view.child(
                div()
                    .id("repository-truncated")
                    .role(Role::Label)
                    .aria_label(notice.clone())
                    .p_2()
                    .text_sm()
                    .text_color(muted)
                    .child(notice),
            );
        }
        if let Some(status) = self.snapshot.inventory_notice() {
            files_view = files_view.child(
                div()
                    .id("repository-inventory-status")
                    .role(Role::Label)
                    .aria_value(status)
                    .p_2()
                    .text_sm()
                    .text_color(muted)
                    .child(status),
            );
        }
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .children(self.changes_bar(cx))
            .child(self.render_diff_controls(cx))
            .child(files_view)
    }

    /// Legacy's line above the changes: the branch, how it stands to its
    /// upstream, the number of files, and Fetch, Pull and Push.
    fn changes_bar(&self, cx: &Context<Self>) -> Option<Div> {
        let combined = self.snapshot.combined.as_ref()?;
        if self.snapshot.sources.is_some() {
            return None;
        }
        let BranchPosition {
            branch,
            ahead,
            behind,
        } = &combined.position;
        let name = match (branch, &combined.head) {
            (Some(branch), _) => {
                let name = file_path_label(branch);
                name.strip_prefix("refs/heads/").unwrap_or(&name).to_owned()
            }
            (None, Some(_)) => "HEAD".into(),
            (None, None) => "…".into(),
        };
        let count = |arrow: &str, count: u32| (count > 0).then(|| format!("{arrow}{count}"));
        let position = [count("↑", *ahead), count("↓", *behind)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        let files = match self.snapshot.files.len() {
            _ if !self.snapshot.inventory_ready && self.snapshot.files.is_empty() => None,
            1 => Some("1 file changed".to_owned()),
            files if self.snapshot.truncated => Some(format!("{files}+ files changed")),
            files => Some(format!("{files} files changed")),
        };
        let muted = cx.theme().muted_foreground;
        let label = |id: &'static str, text: String| {
            div()
                .id(id)
                .role(Role::Label)
                .aria_label(text.clone())
                .flex_none()
                .text_color(muted)
                .child(text)
        };
        let operations = [
            (RemoteOperation::Fetch, "Fetch".to_owned()),
            (RemoteOperation::Pull, "Pull".to_owned()),
            (
                RemoteOperation::Push,
                match ahead {
                    0 => "Push".to_owned(),
                    ahead => format!("Push ({ahead})"),
                },
            ),
        ];
        let buttons = operations.map(|(operation, label)| {
            let checkout = self.snapshot.checkout.clone();
            bind_button_action(
                Button::new(format!("repository-changes-{operation:?}"))
                    .ghost()
                    .small()
                    .label(label)
                    .disabled(!self.snapshot.remote_available(operation)),
                cx,
                move |view, _, cx| {
                    (view.on_action)(RepositoryAction::ChangesRemote {
                        checkout: checkout.clone(),
                        operation,
                    });
                    cx.stop_propagation();
                },
            )
        });
        let status = self
            .snapshot
            .branch_error
            .as_ref()
            .or(self.snapshot.branch_notice.as_ref());
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .px_4()
                .py_1()
                .text_sm()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(design::icon(Glyph::GitBranch).small().text_color(muted))
                        .child(
                            div()
                                .id("repository-changes-branch")
                                .role(Role::Label)
                                .aria_label(format!("Branch {name}"))
                                .min_w_0()
                                .truncate()
                                .child(name),
                        )
                        .when(!position.is_empty(), |row| {
                            row.child(label("repository-changes-position", position))
                        })
                        .children(files.map(|files| label("repository-changes-count", files)))
                        .child(div().flex_1())
                        .children(buttons),
                )
                .children(
                    status
                        .cloned()
                        .map(|status| label("repository-changes-remote", status)),
                ),
        )
    }

    /// Legacy's icons on a file row.
    fn file_actions(&self, key: &FilePath, cx: &Context<Self>) -> Vec<Button> {
        let Some(row) = self
            .snapshot
            .combined
            .as_ref()
            .and_then(|combined| combined.rows.get(key))
            .filter(|_| self.snapshot.sources.is_none() && !self.snapshot.ignore_whitespace)
        else {
            return Vec::new();
        };
        let name = row.label();
        let mut buttons = Vec::new();
        let index = |edit, glyph, tooltip: &str| {
            let key = key.clone();
            bind_button_action(
                design::icon_button(
                    format!("repository-row-{}-{key:?}", index_edit_label(edit)),
                    glyph,
                    format!("{} {name}", index_edit_label(edit)),
                )
                .tooltip(tooltip.to_owned())
                .disabled(self.snapshot.file_edit(&key, edit).is_none()),
                cx,
                move |view, _, cx| {
                    (view.on_action)(RepositoryAction::IndexFile {
                        key: key.clone(),
                        edit,
                    });
                    cx.stop_propagation();
                },
            )
        };
        if row.action(IndexEdit::Stage).is_some() {
            buttons.push(index(IndexEdit::Stage, Glyph::Plus, "Stage file"));
        }
        if self.snapshot.file_discard_request(key).is_some() {
            let busy = self.snapshot.file_discard.as_ref().is_some_and(|discard| {
                matches!(
                    discard.state,
                    FileDiscardState::Preparing(_) | FileDiscardState::Applying(_)
                )
            });
            let key = key.clone();
            buttons.push(bind_button_action(
                design::icon_button(
                    format!("repository-row-Discard-{key:?}"),
                    Glyph::Undo2,
                    format!("Discard changes to {name}"),
                )
                .tooltip("Discard working changes")
                .disabled(busy),
                cx,
                move |view, _, cx| {
                    (view.on_action)(RepositoryAction::DiscardFile(key.clone()));
                    cx.stop_propagation();
                },
            ));
        }
        if row.action(IndexEdit::Unstage).is_some() {
            buttons.push(index(IndexEdit::Unstage, Glyph::Minus, "Unstage file"));
        }
        buttons
    }

    fn file_discard_prompt(&self, key: &FilePath, cx: &Context<Self>) -> Option<Div> {
        let discard = self.snapshot.file_discard.as_ref()?;
        if &discard.key != key {
            return None;
        }
        let prompt = div().flex().items_center().gap_2().px_4().py_1().text_sm();
        let dismiss = |label: &'static str| {
            bind_button_action(
                Button::new("repository-row-discard-cancel")
                    .small()
                    .label(label),
                cx,
                |view, _, cx| {
                    (view.on_action)(RepositoryAction::DismissFileDiscard);
                    cx.stop_propagation();
                },
            )
        };
        Some(match &discard.state {
            FileDiscardState::Preparing(_) => return None,
            FileDiscardState::Applying(_) => prompt.child("Discarding…"),
            FileDiscardState::Refused(message) => prompt
                .child(div().flex_1().child(message.clone()))
                .child(dismiss("Dismiss")),
            FileDiscardState::Confirming(plan) => {
                let path = file_path_label(&plan.request.path);
                let confirm = Arc::clone(plan);
                prompt
                    .child(div().flex_1().child(discard_question(&path, &plan.diff)))
                    .child(dismiss("Cancel"))
                    .child(bind_button_action(
                        Button::new("repository-row-discard-confirm")
                            .small()
                            .danger()
                            .label("Discard")
                            .accessibility_label(format!("Confirm discarding {path}")),
                        cx,
                        move |view, _, cx| {
                            (view.on_action)(RepositoryAction::ConfirmFileDiscard(Arc::clone(
                                &confirm,
                            )));
                            cx.stop_propagation();
                        },
                    ))
            }
        })
    }

    fn index_edit_button(&self, path: &FilePath, cx: &Context<Self>) -> Option<Button> {
        let (edit, previous_path) = self.snapshot.visible_index_edit(path)?;
        let (id, label, applying) = match edit {
            IndexEdit::Stage => ("repository-stage-file", "Stage", "Staging…"),
            IndexEdit::Unstage => ("repository-unstage-file", "Unstage", "Unstaging…"),
        };
        let file = match previous_path {
            Some(previous) => format!("{} → {}", file_path_label(previous), file_path_label(path)),
            None => file_path_label(path),
        };
        let button = Button::new(id);
        match self.snapshot.index_edit.as_ref()? {
            RepositoryIndexEdit::Preparing => Some(
                button
                    .label("Preparing…")
                    .accessibility_label(format!(
                        "Preparing to {} {file}",
                        label.to_ascii_lowercase()
                    ))
                    .disabled(true),
            ),
            RepositoryIndexEdit::Applying => Some(
                button
                    .label(applying)
                    .accessibility_label(format!("{applying} {file}"))
                    .disabled(true),
            ),
            RepositoryIndexEdit::Ready(_) => {
                let plan = self.snapshot.ready_index_edit(path)?.clone();
                Some(bind_button_action(
                    button
                        .label(label)
                        .accessibility_label(format!("{label} {file}")),
                    cx,
                    move |view, _, cx| {
                        view.apply_index_edit(&plan);
                        cx.stop_propagation();
                    },
                ))
            }
            RepositoryIndexEdit::Refused(_) => None,
        }
    }

    fn apply_index_edit(&self, plan: &Arc<IndexEditPlan>) {
        let ready = if let Some(combined) = &self.snapshot.combined {
            let edit = plan.request.edit;
            self.snapshot.inventory_ready
                && !self.snapshot.ignore_whitespace
                && self.snapshot.sources.is_none()
                && self.snapshot.refresh_error.is_none()
                && self.snapshot.checkout == plan.request.checkout
                && self
                    .snapshot
                    .selected
                    .as_ref()
                    .and_then(|key| combined.rows.get(key))
                    .and_then(|row| row.action(edit))
                    .is_some_and(|row| {
                        row.path == plan.request.path
                            && row.previous_path == plan.request.previous_path
                    })
                && combined.diff(edit) == Some(&plan.diff)
                && matches!(combined.plan(edit), Some(RepositoryIndexEdit::Ready(current)) if Arc::ptr_eq(current, plan))
        } else {
            self.snapshot
                .ready_index_edit(&plan.request.path)
                .is_some_and(|current| Arc::ptr_eq(current, plan))
        };
        if ready {
            (self.on_action)(RepositoryAction::ApplyIndexEdit(Arc::clone(plan)));
        }
    }

    fn discard_controls(&self, cx: &Context<Self>) -> Option<Div> {
        let (request, diff) = self.snapshot.visible_discard()?;
        let path = file_path_label(&request.path);
        let controls = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_4()
            .py_1();
        match &self.snapshot.discard {
            Some(RepositoryDiscard::Preparing(_, _)) => Some(
                controls.child(
                    Button::new("repository-discard-preparing")
                        .label("Preparing discard…")
                        .disabled(true),
                ),
            ),
            Some(RepositoryDiscard::Applying(_)) => Some(
                controls.child(
                    Button::new("repository-discard-applying")
                        .label("Discarding…")
                        .disabled(true),
                ),
            ),
            Some(RepositoryDiscard::Confirming(plan))
                if plan.request == request && &plan.diff == diff.as_ref() =>
            {
                let confirm = Arc::clone(plan);
                let cancel = Arc::clone(plan);
                Some(
                    controls
                        .child(
                            div()
                                .flex_1()
                                .text_sm()
                                .child(discard_question(&path, &plan.diff)),
                        )
                        .child(bind_button_action(
                            Button::new("repository-discard-cancel").label("Cancel Discard"),
                            cx,
                            move |view, _, cx| {
                                (view.on_action)(RepositoryAction::CancelDiscard(Arc::clone(
                                    &cancel,
                                )));
                                cx.stop_propagation();
                            },
                        ))
                        .child(bind_button_action(
                            Button::new("repository-discard-confirm")
                                .label("Confirm Discard")
                                .accessibility_label(format!("Confirm Discard {path}")),
                            cx,
                            move |view, _, cx| {
                                (view.on_action)(RepositoryAction::ConfirmDiscard(Arc::clone(
                                    &confirm,
                                )));
                                cx.stop_propagation();
                            },
                        )),
                )
            }
            Some(RepositoryDiscard::Confirming(_)) => None,
            state => {
                let diff = Arc::clone(diff);
                let refusal = match state {
                    Some(RepositoryDiscard::Refused(message)) => Some(message.clone()),
                    _ => None,
                };
                Some(
                    controls
                        .when_some(refusal, |row, message| {
                            row.child(div().flex_1().text_sm().child(message))
                        })
                        .child(bind_button_action(
                            Button::new("repository-discard-file")
                                .label("Discard")
                                .accessibility_label(format!("Discard {path}")),
                            cx,
                            move |view, _, cx| {
                                (view.on_action)(RepositoryAction::PrepareDiscard(
                                    request.clone(),
                                    Arc::clone(&diff),
                                ));
                                cx.stop_propagation();
                            },
                        )),
                )
            }
        }
    }

    fn open_working_file_button(&self, row: &ChangedFile, cx: &Context<Self>) -> Option<Button> {
        let action = self.snapshot.working_file_action_for_row(row)?;
        let label = format!("Open {}", file_path_label(&action.path));
        let key = &row.path;
        Some(bind_button_action(
            design::icon_button(
                format!("repository-open-working-file-{key:?}"),
                Glyph::FileText,
                label,
            ),
            cx,
            move |view, _, cx| {
                if let Some(current) = view.snapshot.working_file_action(&action.key)
                    && current == action
                {
                    (view.on_action)(RepositoryAction::OpenWorkingFile(current));
                }
                cx.stop_propagation();
            },
        ))
    }

    fn expanded_diff(
        &self,
        path: &FilePath,
        expanded: &ExpandedRepositoryFile,
        cx: &Context<Self>,
    ) -> AnyElement {
        if let Some(combined) = &self.snapshot.combined {
            return self.combined_diff(combined, path, expanded, cx);
        }
        let muted = cx.theme().muted_foreground;
        let focused = self.snapshot.selected.as_ref() == Some(path);
        let current = file_path_label(path);
        let previous = self
            .snapshot
            .files
            .iter()
            .find(|file| &file.path == path)
            .and_then(|file| file.previous_path.as_ref());
        let title = previous.map_or_else(
            || current.clone(),
            |previous| format!("{} → {current}", file_path_label(previous)),
        );
        let refusal = match (
            self.snapshot.visible_index_edit(path),
            self.snapshot.index_edit.as_ref(),
        ) {
            (Some(_), Some(RepositoryIndexEdit::Refused(message))) => Some(message.clone()),
            _ => None,
        };
        let body = self
            .image_body(path, ImagePatch::Comparison, &self.snapshot.comparison, cx)
            .unwrap_or_else(|| {
                self.patch_body(
                    self.diff_views
                        .get(path)
                        .and_then(|views| views[0].as_ref()),
                    expanded,
                    self.snapshot.ignore_whitespace,
                    muted,
                )
            });
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_ellipsis_middle()
                                    .font_semibold()
                                    .child(title),
                            )
                            .when_some(self.index_edit_button(path, cx), |header, button| {
                                header.child(button)
                            }),
                    )
                    .when(focused, |header| header.children(self.discard_controls(cx)))
                    .when_some(refusal, |header, message| {
                        let path = path.clone();
                        header.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().flex_1().text_sm().text_color(muted).child(message))
                                .child(bind_button_action(
                                    Button::new("repository-index-edit-retry").label("Retry"),
                                    cx,
                                    move |view, _, cx| {
                                        if view.snapshot.visible_index_edit(&path).is_some()
                                            && matches!(
                                                view.snapshot.index_edit,
                                                Some(RepositoryIndexEdit::Refused(_))
                                            )
                                        {
                                            (view.on_action)(RepositoryAction::RetryIndexEdit);
                                        }
                                        cx.stop_propagation();
                                    },
                                )),
                        )
                    }),
            )
            .child(body)
            .into_any_element()
    }

    fn combined_diff(
        &self,
        combined: &CombinedRepository,
        key: &FilePath,
        expanded: &ExpandedRepositoryFile,
        cx: &Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let Some(row) = combined.rows.get(key) else {
            return diff_message("Diff unavailable", muted);
        };
        let focused = self.snapshot.selected.as_ref() == Some(key);
        let ignore_whitespace = self.snapshot.ignore_whitespace;
        let show_actions = focused && !ignore_whitespace;
        let net = if ignore_whitespace {
            combined.inventory_net.get(key)
        } else {
            match expanded {
                ExpandedRepositoryFile::Combined(diff) => diff.net.as_ref(),
                _ => None,
            }
        };
        let patches = [
            (IndexEdit::Unstage, "Staged Changes"),
            (IndexEdit::Stage, "Working Tree Changes"),
        ];
        div()
            .id("repository-combined-diff")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .flex()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_ellipsis_middle()
                            .font_semibold()
                            .child(row.label()),
                    )
                    .child(
                        div()
                            .id("repository-combined-area")
                            .role(Role::Label)
                            .aria_label(row.area_label())
                            .text_sm()
                            .child(row.area_label()),
                    )
                    .when_some(net, |header, net| {
                        let counts = format!("Net changes +{} −{}", net.additions, net.deletions);
                        header.child(
                            div()
                                .id("repository-combined-counts")
                                .role(Role::Label)
                                .aria_label(counts.clone())
                                .text_sm()
                                .child(counts),
                        )
                    }),
            )
            .children(
                patches
                    .into_iter()
                    .enumerate()
                    .filter(|(_, (edit, _))| {
                        row.action(*edit).is_some()
                            && (*edit == IndexEdit::Stage || row.conflict().is_none())
                    })
                    .map(|(index, (edit, heading))| {
                        let changed = row.action(edit).expect("visible change area");
                        let name = changed.previous_path.as_ref().map_or_else(
                            || file_path_label(&changed.path),
                            |previous| {
                                format!(
                                    "{} → {}",
                                    file_path_label(previous),
                                    file_path_label(&changed.path)
                                )
                            },
                        );
                        let edits = match row.conflict() {
                            Some(_) => vec![IndexEdit::Unstage, IndexEdit::Stage],
                            None => vec![edit],
                        };
                        let edits = edits.into_iter().filter(|_| show_actions);
                        let buttons: Vec<_> = edits
                            .clone()
                            .map(|edit| combined_index_button(combined, edit, &name, cx))
                            .collect();
                        let refused: Vec<_> = edits
                            .filter_map(|edit| match combined.plan(edit) {
                                Some(RepositoryIndexEdit::Refused(message)) => {
                                    Some((edit, message.clone()))
                                }
                                _ => None,
                            })
                            .collect();
                        let (patch, comparison) = match edit {
                            IndexEdit::Stage => (ImagePatch::Working, Comparison::Working),
                            IndexEdit::Unstage => (ImagePatch::Staged, Comparison::Staged),
                        };
                        let body =
                            self.image_body(key, patch, &comparison, cx)
                                .unwrap_or_else(|| {
                                    self.patch_body(
                                        self.diff_views
                                            .get(key)
                                            .and_then(|views| views[index].as_ref()),
                                        expanded,
                                        ignore_whitespace,
                                        muted,
                                    )
                                });
                        div()
                            .id(format!("repository-combined-patch-{heading}"))
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap_2()
                                    .px_4()
                                    .py_1()
                                    .child(
                                        div()
                                            .id("repository-combined-patch-title")
                                            .role(Role::Label)
                                            .aria_label(if focused {
                                                heading.to_owned()
                                            } else {
                                                format!("{heading} for {}", file_path_label(key))
                                            })
                                            .flex_1()
                                            .font_semibold()
                                            .child(heading),
                                    )
                                    .children(buttons),
                            )
                            .when(show_actions && edit == IndexEdit::Stage, |section| {
                                section.children(self.discard_controls(cx))
                            })
                            .children(refused.into_iter().map(|(edit, message)| {
                                let action = index_edit_label(edit);
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .px_4()
                                    .child(
                                        div().flex_1().text_sm().text_color(muted).child(message),
                                    )
                                    .child(bind_button_action(
                                        Button::new(format!("repository-combined-retry-{action}"))
                                            .label("Retry"),
                                        cx,
                                        move |view, _, _| {
                                            (view.on_action)(
                                                RepositoryAction::RetryCombinedIndexEdit(edit),
                                            )
                                        },
                                    ))
                            }))
                            .child(body)
                    }),
            )
            .into_any_element()
    }

    fn sync_diff_view(&mut self, cx: &mut Context<Self>) {
        let (mode, context_lines, word_diff) =
            (self.diff_mode, self.diff_context.lines(), self.word_diff);
        let ignore_whitespace = self.snapshot.ignore_whitespace;
        let sync = |view: &mut Option<RepositoryDiffView>,
                    source: Option<&FileDiff>,
                    large: Option<&Arc<LargeText>>,
                    loaded: bool,
                    cx: &mut Context<Self>| {
            let Some(source) = source else {
                *view = None;
                return;
            };
            let deferred = large.is_some_and(|large| large.diff.deferred && !loaded);
            if view.as_ref().is_some_and(|view| {
                &view.source == source && view.large.as_ref() == large && view.deferred == deferred
            }) {
                return;
            }
            let file = match large {
                Some(_) if deferred => Ok(None),
                Some(large) => large.diff.file.clone(),
                None => repository_diff::prepare(source, ignore_whitespace),
            };
            let state = file.map(|file| {
                file.map(|file| {
                    cx.new(|cx| {
                        DiffState::new([file], cx)
                            .with_mode(mode)
                            .with_context_lines(context_lines)
                            .with_min_collapsed_lines(1)
                            .with_inline_unit(word_diff.then_some(DiffInlineUnit::Word))
                    })
                })
            });
            *view = Some(RepositoryDiffView {
                source: source.clone(),
                large: large.cloned(),
                deferred,
                state,
            });
        };
        let expanded = &self.snapshot.expanded;
        self.diff_views
            .retain(|path, _| expanded.contains_key(path));
        self.loaded_diffs
            .retain(|(path, _)| expanded.contains_key(path));
        for (path, file) in expanded {
            let sources = match file {
                ExpandedRepositoryFile::Diff(diff) => {
                    [(ImagePatch::Comparison, Some(diff.as_ref())), NO_PATCH]
                }
                ExpandedRepositoryFile::Combined(diff) => [
                    (ImagePatch::Staged, diff.staged.as_ref()),
                    (ImagePatch::Working, diff.working.as_ref()),
                ],
                ExpandedRepositoryFile::Loading | ExpandedRepositoryFile::Failed => {
                    [NO_PATCH, NO_PATCH]
                }
            };
            let views = self.diff_views.entry(path.clone()).or_default();
            for (view, (patch, source)) in views.iter_mut().zip(sources) {
                let key = (path.clone(), patch);
                let large = match self.snapshot.images.get(&key) {
                    Some(ImagePreview::Text(large)) => Some(large),
                    _ => None,
                };
                let loaded = self.loaded_diffs.contains(&key);
                sync(view, source, large, loaded, cx);
            }
        }
    }

    fn update_diff_state(&mut self, cx: &mut Context<Self>) {
        for state in self
            .diff_views
            .values()
            .flatten()
            .flatten()
            .filter_map(|view| view.state.as_ref().ok().and_then(Option::as_ref))
        {
            state.update(cx, |state, cx| {
                state.set_mode(self.diff_mode, cx);
                state.set_context_lines(self.diff_context.lines(), cx);
                state.set_inline_unit(self.word_diff.then_some(DiffInlineUnit::Word), cx);
            });
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn image_body(
        &self,
        path: &FilePath,
        patch: ImagePatch,
        comparison: &Comparison,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let preview = self.snapshot.images.get(&(path.clone(), patch))?;
        let muted = cx.theme().muted_foreground;
        match preview {
            ImagePreview::LoadingText => return Some(diff_message("Loading diff…", muted)),
            ImagePreview::TextUnavailable => return Some(diff_message("Diff unavailable", muted)),
            ImagePreview::Text(large)
                if large.diff.deferred && !self.loaded_diffs.contains(&(path.clone(), patch)) =>
            {
                let key = (path.clone(), patch);
                return Some(
                    div()
                        .p_4()
                        .child(bind_button_action(
                            Button::new(format!("repository-load-large-diff-{key:?}"))
                                .label("Load large diff"),
                            cx,
                            move |view, _, cx| {
                                view.loaded_diffs.insert(key.clone());
                                cx.stop_propagation();
                                cx.notify();
                            },
                        ))
                        .into_any_element(),
                );
            }
            ImagePreview::Text(_) => return None,
            ImagePreview::Loading | ImagePreview::Ready(_) | ImagePreview::Unavailable => {}
        }
        let labels = match comparison {
            Comparison::Staged => ["HEAD image", "Index image"],
            Comparison::Working => ["Index image", "Working Tree image"],
            Comparison::Commit { .. } => ["Parent image", "Commit image"],
            Comparison::Commits { .. } => ["Before image", "After image"],
        };
        Some(
            div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .flex()
                .gap_3()
                .p_3()
                .children(labels.into_iter().enumerate().map(|(index, label)| {
                    let body = match preview {
                        ImagePreview::Loading => diff_message("Loading image…", muted),
                        ImagePreview::Ready(sides) => match &sides[index] {
                            ImageSide::Missing => diff_message("No image at this revision", muted),
                            ImageSide::Unavailable => diff_message("Image unavailable", muted),
                            ImageSide::Ready(raster) => {
                                img(ImageSource::Render(Arc::clone(raster)))
                                    .size_full()
                                    .object_fit(ObjectFit::Contain)
                                    .into_any_element()
                            }
                        },
                        _ => diff_message("Image unavailable", muted),
                    };
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .id(("repository-image-label", index))
                                .role(Role::Label)
                                .aria_label(label)
                                .text_sm()
                                .text_color(muted)
                                .child(label),
                        )
                        .child(div().flex_1().min_h_0().min_w_0().child(body))
                }))
                .into_any_element(),
        )
    }

    fn patch_body(
        &self,
        view: Option<&RepositoryDiffView>,
        expanded: &ExpandedRepositoryFile,
        ignore_whitespace: bool,
        muted: Hsla,
    ) -> AnyElement {
        match view.map(|view| &view.state) {
            Some(Ok(Some(state))) => self.render_diff_contents(state).into_any_element(),
            Some(Ok(None)) if ignore_whitespace => {
                diff_message("No text changes when ignoring whitespace", muted)
            }
            Some(Ok(None)) => diff_message("No text changes", muted),
            Some(Err(message)) => diff_message(message, muted),
            None if matches!(expanded, ExpandedRepositoryFile::Failed) => {
                diff_message("Diff unavailable", muted)
            }
            None => diff_message("Loading diff…", muted),
        }
    }

    fn render_diff_contents(&self, state: &Entity<DiffState>) -> Diff {
        Diff::new(state)
            .header_visible(false)
            .syntax_highlight(false)
            .soft_wrap(self.wrap_diff)
            .flex_1()
            .min_h_0()
            .min_w_0()
    }

    /// Legacy comparison header: Collapse all, then the Display menu's
    /// checked toggles.
    fn render_diff_controls(&self, cx: &Context<Self>) -> impl IntoElement {
        let pane = cx.entity().downgrade();
        let can_copy = self.snapshot.can_copy_apply_command();
        let display = (
            self.diff_mode == DiffMode::Split,
            self.word_diff,
            self.wrap_diff,
            self.snapshot.ignore_whitespace,
            self.diff_context == DiffContext::Full,
        );
        div()
            .id("repository-diff-controls")
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .gap_1()
            .px_2()
            .py_1()
            .child(bind_button_action(
                design::icon_button(
                    "repository-collapse-all",
                    Glyph::ChevronsUpDown,
                    "Collapse all",
                )
                .disabled(self.snapshot.expanded.is_empty()),
                cx,
                |view, _, cx| {
                    (view.on_action)(RepositoryAction::CollapseAll);
                    cx.stop_propagation();
                },
            ))
            .child(MenuButton::new(
                Button::new("repository-display")
                    .ghost()
                    .small()
                    .icon(design::icon(Glyph::Settings2))
                    .label("Display"),
                "repository-display-menu",
                "Display",
                move |_, _| {
                    let (split, word, wrap, whitespace, full) = display;
                    let toggles: [(&str, bool, DisplayToggle); 5] = [
                        ("Split diff", split, |view| {
                            view.diff_mode = if view.diff_mode == DiffMode::Split {
                                DiffMode::Unified
                            } else {
                                DiffMode::Split
                            };
                            None
                        }),
                        ("Word differences", word, |view| {
                            view.word_diff = !view.word_diff;
                            None
                        }),
                        ("Wrap lines", wrap, |view| {
                            view.wrap_diff = !view.wrap_diff;
                            None
                        }),
                        ("Ignore whitespace", whitespace, |view| {
                            Some(RepositoryAction::SetIgnoreWhitespace(
                                !view.snapshot.ignore_whitespace,
                            ))
                        }),
                        ("Full file context", full, |view| {
                            view.diff_context = if view.diff_context == DiffContext::Full {
                                DiffContext::Surrounding
                            } else {
                                DiffContext::Full
                            };
                            None
                        }),
                    ];
                    let toggles = toggles.map(|(label, checked, toggle)| {
                        let pane = pane.clone();
                        MenuRow::new(label, label, move |_, _, cx| {
                            let _ = pane.update(cx, |view, cx| match toggle(view) {
                                Some(action) => (view.on_action)(action),
                                None => view.update_diff_state(cx),
                            });
                        })
                        .checked(checked)
                    });
                    let pane = pane.clone();
                    let copy = MenuRow::new("copy", "Copy apply command", move |_, _, cx| {
                        let _ = pane.update(cx, |view, _| {
                            (view.on_action)(RepositoryAction::CopyApplyCommand);
                        });
                    })
                    .enabled(can_copy);
                    vec![toggles.into(), vec![copy]]
                },
            ))
    }
}

impl Render for RepositoryPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_diff_view(cx);
        self.sync_commit_input(window, cx);
        self.sync_branch_input(window, cx);
        let entering_pull_request = matches!(
            &self.snapshot.sources,
            Some(RepositorySources::Worktrees(worktrees))
                if matches!(worktrees.pull_request, Some(worktrees::PullRequestForm::Input))
        );
        if entering_pull_request && self.pull_request_url.is_none() {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("https://github.com/owner/repository/pull/42")
            });
            cx.subscribe(&input, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            self.pull_request_url = Some(input);
        } else if !entering_pull_request {
            self.pull_request_url = None;
        }
        let theme = cx.theme();
        let (border, background, foreground) = (theme.border, theme.background, theme.foreground);
        let choosing_worktrees =
            matches!(self.snapshot.sources, Some(RepositorySources::Worktrees(_)));
        let toolbar = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(border)
            .child(bind_button_action(
                Button::new("repository-combined")
                    .label("Changes")
                    .selected(self.snapshot.combined.is_some() && !choosing_worktrees),
                cx,
                |view, _, cx| {
                    (view.on_action)(RepositoryAction::CompareCombined);
                    cx.stop_propagation();
                },
            ))
            .child(self.comparison_button(
                "repository-working",
                "Working Tree",
                Comparison::Working,
                cx,
            ))
            .child(self.comparison_button("repository-staged", "Staged", Comparison::Staged, cx))
            .child(bind_button_action(
                Button::new("repository-history").label("History"),
                cx,
                |view, _, cx| {
                    (view.on_action)(RepositoryAction::History);
                    cx.stop_propagation();
                },
            ))
            .child(bind_button_action(
                Button::new("repository-branches").label("Branches"),
                cx,
                |view, _, cx| {
                    (view.on_action)(RepositoryAction::Branches);
                    cx.stop_propagation();
                },
            ))
            .child(bind_button_action(
                Button::new("repository-worktrees")
                    .label("Worktrees")
                    .selected(choosing_worktrees),
                cx,
                |view, _, cx| {
                    (view.on_action)(RepositoryAction::Worktrees);
                    cx.stop_propagation();
                },
            ));
        let error = self
            .snapshot
            .error
            .as_ref()
            .or(self.snapshot.refresh_error.as_ref())
            .or(match &self.snapshot.apply_command {
                ApplyCommandCopy::Failed(message) => Some(message),
                _ => None,
            })
            .cloned();
        let header = div()
            .flex_none()
            .child(self.remote_row(cx))
            .child(self.tabs(cx));
        if self.tab == RepositoryTab::PullRequests {
            let worktrees = match &self.snapshot.sources {
                Some(RepositorySources::Worktrees(worktrees)) => Some(worktrees),
                _ => None,
            };
            return div()
                .size_full()
                .min_h_0()
                .bg(background)
                .text_color(foreground)
                .flex()
                .flex_col()
                .child(header)
                .children(
                    worktrees.map(|worktrees| {
                        worktrees.pull_requests(self.pull_request_url.as_ref(), cx)
                    }),
                )
                .child(self.pull_request_list(window, cx))
                .into_any_element();
        }
        let body = if let Some(RepositorySources::Worktrees(worktrees)) = &self.snapshot.sources {
            worktrees
                .render(self.snapshot.checkout.as_ref(), cx)
                .into_any_element()
        } else {
            self.changes(cx).into_any_element()
        };
        div()
            .size_full()
            .min_h_0()
            .bg(background)
            .text_color(foreground)
            .flex()
            .flex_col()
            .child(header)
            .child(toolbar)
            .when_some(
                self.snapshot
                    .opened_pull_request
                    .as_ref()
                    .filter(|_| self.snapshot.sources.is_none()),
                |pane, opened| {
                    pane.child(
                        div()
                            .id("repository-pull-request-title")
                            .role(Role::Heading)
                            .aria_label(opened.title.clone())
                            .flex_none()
                            .truncate()
                            .px_4()
                            .py_2()
                            .border_b_1()
                            .border_color(border)
                            .text_sm()
                            .child(opened.title.clone()),
                    )
                },
            )
            .when_some(self.commit_form(cx), |pane, form| pane.child(form))
            .when_some(self.branch_form(cx), |pane, form| pane.child(form))
            .when_some(self.branch_deletion_confirmation(cx), |pane, prompt| {
                pane.child(prompt)
            })
            .when_some(self.branch_cleanup_confirmation(cx), |pane, prompt| {
                pane.child(prompt)
            })
            .when_some(self.sources(cx), |pane, sources| pane.child(sources))
            .when_some(error, |element, error| {
                element.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_3()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(border)
                        .child(div().flex_1().text_sm().child(error))
                        .child(Button::new("repository-retry").label("Retry").on_click(
                            cx.listener(|view, _, _, cx| {
                                (view.on_action)(RepositoryAction::Retry);
                                cx.stop_propagation();
                            }),
                        )),
                )
            })
            .child(body)
            .into_any_element()
    }
}

fn commit_draft_problem(message: &str) -> Option<&'static str> {
    if message.len() > MAX_COMMIT_MESSAGE_BYTES {
        return Some("Commit messages are limited to 16 KiB.");
    }
    if message.contains('\0') {
        return Some("Commit messages cannot contain NUL characters.");
    }
    None
}

fn index_edit_label(edit: IndexEdit) -> &'static str {
    match edit {
        IndexEdit::Stage => "Stage",
        IndexEdit::Unstage => "Unstage",
    }
}

/// Stages or unstages the focused file `name` once its plan is ready.
fn combined_index_button(
    combined: &CombinedRepository,
    edit: IndexEdit,
    name: &str,
    cx: &Context<RepositoryPane>,
) -> Button {
    let action = index_edit_label(edit);
    let button = Button::new(format!("repository-combined-index-{action}"))
        .label(action)
        .accessibility_label(format!("{action} {name}"));
    let Some(RepositoryIndexEdit::Ready(plan)) = combined.plan(edit) else {
        return button.disabled(true);
    };
    let plan = Arc::clone(plan);
    bind_button_action(button, cx, move |view, _, cx| {
        view.apply_index_edit(&plan);
        cx.stop_propagation();
    })
}

/// Electron's questions. The index has no side of an untracked file.
fn discard_question(path: &str, diff: &FileDiff) -> String {
    if matches!(diff.old, DiffSide::Missing) {
        format!("Delete untracked file {path}?")
    } else {
        format!("Discard working changes to {path}? Staged changes will be preserved.")
    }
}

/// The compact status badge beside a changed file name. Like the legacy
/// changes list, plain working-tree modifications carry no badge; the name
/// keeps the row's width.
fn change_badge(row: Option<&CombinedRow>, kind: ChangeKind) -> Option<&'static str> {
    if kind == ChangeKind::Conflicted {
        return Some(change_label(kind));
    }
    if let Some(row) = row {
        return (row.staged.is_some()).then(|| row.area_label());
    }
    match kind {
        ChangeKind::Modified => None,
        ChangeKind::Added | ChangeKind::Untracked => Some("New"),
        other => Some(change_label(other)),
    }
}

fn change_label(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Added => "Added",
        ChangeKind::Deleted => "Deleted",
        ChangeKind::Modified => "Modified",
        ChangeKind::Renamed => "Renamed",
        ChangeKind::TypeChanged => "Type changed",
        ChangeKind::Conflicted => "Conflict",
        ChangeKind::Untracked => "Untracked",
    }
}

pub(super) fn file_path_label(path: &FilePath) -> String {
    let mut label = String::new();
    let push_char = |label: &mut String, ch: char| {
        if ch.is_control() || ch == '\\' {
            label.extend(ch.escape_debug());
        } else {
            label.push(ch);
        }
    };
    match path {
        FilePath::Utf8(path) => {
            for ch in path.chars() {
                push_char(&mut label, ch);
            }
        }
        FilePath::UnixBytes(path) => {
            for chunk in path.utf8_chunks() {
                for ch in chunk.valid().chars() {
                    push_char(&mut label, ch);
                }
                for byte in chunk.invalid() {
                    let _ = write!(label, "\\x{byte:02X}");
                }
            }
        }
        FilePath::WindowsUtf16(path) => {
            for ch in char::decode_utf16(path.iter().copied()) {
                match ch {
                    Ok(ch) => push_char(&mut label, ch),
                    Err(error) => {
                        let _ = write!(label, "\\u{{{:04X}}}", error.unpaired_surrogate());
                    }
                }
            }
        }
    }
    label
}

type DisplayToggle = fn(&mut RepositoryPane) -> Option<RepositoryAction>;

/// A command that arrived since the last snapshot.
fn copied_command<'a>(
    shown: &ApplyCommandCopy,
    received: &'a ApplyCommandCopy,
) -> Option<&'a Arc<str>> {
    let ApplyCommandCopy::Ready(command) = received else {
        return None;
    };
    let seen = matches!(shown, ApplyCommandCopy::Ready(shown) if Arc::ptr_eq(shown, command));
    (!seen).then_some(command)
}

fn diff_message(message: &str, muted: Hsla) -> AnyElement {
    div()
        .p_4()
        .text_color(muted)
        .child(message.to_owned())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::repository_rpc::DiffSide;

    #[test]
    fn each_received_apply_command_is_copied_once() {
        let ready = |text: &str| ApplyCommandCopy::Ready(text.into());
        let first = ready("git apply");
        assert!(copied_command(&ApplyCommandCopy::Reading, &first).is_some());
        assert!(copied_command(&first, &first.clone()).is_none());
        assert!(copied_command(&first, &ready("git apply")).is_some());
        assert!(copied_command(&first, &ApplyCommandCopy::Reading).is_none());
    }

    #[test]
    fn each_tab_asks_for_what_it_shows() {
        use std::{cell::RefCell, rc::Rc};
        let actions = Rc::new(RefCell::new(Vec::new()));
        for tab in [RepositoryTab::SourceControl, RepositoryTab::PullRequests] {
            let received = Rc::clone(&actions);
            let pane = RepositoryPane::new(Arc::default(), tab, move |action| {
                received.borrow_mut().push(match action {
                    RepositoryAction::Worktrees => "checkouts",
                    RepositoryAction::PullRequests(PullRequestsIntent::Show) => "list",
                    RepositoryAction::PullRequests(PullRequestsIntent::Remotes) => "remotes",
                    _ => "other",
                });
            });
            assert_eq!(pane.tab, tab);
        }
        assert_eq!(*actions.borrow(), ["remotes", "checkouts", "list"]);
    }

    #[test]
    fn changed_file_badges_leave_plain_working_edits_to_the_name() {
        use cate_protocol::repository_rpc::{ChangeArea, FileStatus};

        let status = |area| FileStatus {
            path: FilePath::Utf8("working-notes.txt".into()),
            previous_path: None,
            area,
            kind: ChangeKind::Modified,
        };
        let working = CombinedRow {
            staged: None,
            working: Some(status(ChangeArea::Working)),
        };
        let staged = CombinedRow {
            staged: Some(status(ChangeArea::Staged)),
            working: None,
        };
        let partial = CombinedRow {
            staged: Some(status(ChangeArea::Staged)),
            working: Some(status(ChangeArea::Working)),
        };
        assert_eq!(change_badge(Some(&working), ChangeKind::Modified), None);
        assert_eq!(
            change_badge(Some(&staged), ChangeKind::Modified),
            Some("Staged")
        );
        assert_eq!(
            change_badge(Some(&partial), ChangeKind::Modified),
            Some("Partly staged")
        );
        assert_eq!(change_badge(None, ChangeKind::Modified), None);
        assert_eq!(change_badge(None, ChangeKind::Untracked), Some("New"));
        for row in [None, Some(&working), Some(&partial)] {
            assert_eq!(change_badge(row, ChangeKind::Conflicted), Some("Conflict"));
        }
        assert_eq!(change_badge(None, ChangeKind::Deleted), Some("Deleted"));
    }

    #[test]
    fn discard_asks_whether_a_file_is_restored_or_deleted() {
        let text = || DiffSide::Text { text: "a".into() };
        let question = |old, new| {
            let hunks = None;
            discard_question("a.txt", &FileDiff { old, new, hunks })
        };
        assert_eq!(
            question(text(), DiffSide::Missing),
            "Discard working changes to a.txt? Staged changes will be preserved."
        );
        assert_eq!(
            question(DiffSide::Missing, DiffSide::Binary),
            "Delete untracked file a.txt?"
        );
    }

    #[test]
    fn repository_labels_distinguish_native_paths_and_escape_control_characters() {
        assert_eq!(file_path_label(&FilePath::Utf8("é.txt".into())), "é.txt");
        assert_eq!(
            file_path_label(&FilePath::UnixBytes(b"line\n/\xFF".to_vec())),
            "line\\n/\\xFF"
        );
        assert_eq!(
            file_path_label(&FilePath::UnixBytes(b"line\n/\\xFF".to_vec())),
            "line\\n/\\\\xFF"
        );
        assert_eq!(
            file_path_label(&FilePath::WindowsUtf16(vec![0xD800])),
            "\\u{D800}"
        );
    }

    #[test]
    fn combined_working_file_uses_the_live_rename_destination_and_excludes_deletions() {
        use cate_protocol::repository_rpc::{
            ChangeArea, CombinedRepositoryStatus, CombinedStatusRow, FileStatus,
        };

        let index_path = FilePath::Utf8("indexed.txt".into());
        let working_path = FilePath::UnixBytes(b"live-\xFF.txt".to_vec());
        let mut status = CombinedRepositoryStatus {
            repository_present: true,
            head: None,
            rows: vec![CombinedStatusRow {
                index_path: index_path.clone(),
                staged: Some(FileStatus {
                    path: index_path.clone(),
                    previous_path: None,
                    area: ChangeArea::Staged,
                    kind: ChangeKind::Modified,
                }),
                working: Some(FileStatus {
                    path: working_path.clone(),
                    previous_path: Some(index_path.clone()),
                    area: ChangeArea::Working,
                    kind: ChangeKind::Renamed,
                }),
                net: None,
            }],
            ..Default::default()
        };
        let mut combined = CombinedRepository::default();
        let mut snapshot = RepositorySnapshot {
            files: combined.replace_inventory(status.clone()),
            combined: Some(combined),
            inventory_ready: true,
            ..RepositorySnapshot::default()
        };
        assert_eq!(
            snapshot.working_file_action(&index_path).unwrap().path,
            working_path
        );
        status.rows[0].working = Some(FileStatus {
            path: index_path.clone(),
            previous_path: None,
            area: ChangeArea::Working,
            kind: ChangeKind::Deleted,
        });
        snapshot.files = snapshot
            .combined
            .as_mut()
            .unwrap()
            .replace_inventory(status);
        assert!(snapshot.working_file_action(&index_path).is_none());
    }

    #[test]
    fn repository_index_action_rechecks_the_current_selection_and_plan() {
        use cate_protocol::repository_rpc::IndexEditRequest;
        use std::{cell::RefCell, rc::Rc};

        let path = FilePath::UnixBytes(b"Case-sensitive.txt".to_vec());
        let checkout = WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "first registration".into(),
        };
        let diff = FileDiff {
            old: DiffSide::Text { text: "old".into() },
            new: DiffSide::Text { text: "new".into() },
            hunks: None,
        };
        let plan = Arc::new(IndexEditPlan {
            request: IndexEditRequest {
                path: path.clone(),
                previous_path: Some(FilePath::Utf8("old-name.txt".into())),
                edit: IndexEdit::Stage,
                checkout: Some(checkout.clone()),
            },
            observation: [5; 32],
            diff: diff.clone(),
        });
        let snapshot = RepositorySnapshot {
            comparison: Comparison::Working,
            checkout: Some(checkout),
            files: vec![ChangedFile {
                path: path.clone(),
                previous_path: plan.request.previous_path.clone(),
                kind: ChangeKind::Renamed,
            }],
            inventory_ready: true,
            selected: Some(path),
            diff: Some(Arc::new(diff)),
            index_edit: Some(RepositoryIndexEdit::Ready(Arc::clone(&plan))),
            ..RepositorySnapshot::default()
        };
        let actions = Rc::new(RefCell::new(Vec::new()));
        let received = Rc::clone(&actions);
        let mut pane = RepositoryPane::new(
            Arc::new(snapshot.clone()),
            RepositoryTab::default(),
            move |action| {
                match action {
                    RepositoryAction::ApplyIndexEdit(plan) => received.borrow_mut().push(plan),
                    // The header's remotes, asked for when the pane opens.
                    RepositoryAction::PullRequests(PullRequestsIntent::Remotes) => {}
                    _ => panic!("unexpected repository action"),
                }
            },
        );
        pane.apply_index_edit(&plan);
        assert!(Arc::ptr_eq(&actions.borrow_mut().pop().unwrap(), &plan));
        Arc::make_mut(&mut pane.snapshot).ignore_whitespace = true;
        pane.apply_index_edit(&plan);
        assert!(actions.borrow().is_empty());
        Arc::make_mut(&mut pane.snapshot).ignore_whitespace = false;
        pane.apply_index_edit(&plan);
        assert!(Arc::ptr_eq(&actions.borrow_mut().pop().unwrap(), &plan));

        let stale = [
            RepositorySnapshot {
                index_edit: Some(RepositoryIndexEdit::Ready(Arc::new((*plan).clone()))),
                ..snapshot.clone()
            },
            RepositorySnapshot {
                comparison: Comparison::Staged,
                ..snapshot.clone()
            },
            RepositorySnapshot {
                checkout: Some(WorktreeRepositorySelection {
                    observation: "replacement registration".into(),
                    ..snapshot.checkout.clone().unwrap()
                }),
                ..snapshot.clone()
            },
            RepositorySnapshot {
                diff: None,
                ..snapshot.clone()
            },
            RepositorySnapshot {
                files: vec![ChangedFile {
                    previous_path: Some(FilePath::Utf8("other-name.txt".into())),
                    ..snapshot.files[0].clone()
                }],
                ..snapshot.clone()
            },
            RepositorySnapshot {
                files: Vec::new(),
                ..snapshot
            },
        ];
        for snapshot in stale {
            pane.snapshot = Arc::new(snapshot);
            pane.apply_index_edit(&plan);
        }
        assert!(actions.borrow().is_empty());
    }
}
