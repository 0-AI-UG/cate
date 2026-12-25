use crate::{
    file_rpc::FilePath,
    repository_rpc::{ChangedFile, FileDiff},
    terminal_rpc::SessionId,
};
use cate_model::{EpochId, PanelId, RecordedAgent, WorktreeId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_EDIT_HISTORY_PAGE: u16 = 64;
/// Lines of a recorded diff that one read answers.
pub const EDIT_DIFF_PAGE_ROWS: usize = 200;

/// The checkout a terminal worked in when its agent made an edit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", deny_unknown_fields)]
pub enum EditCheckout {
    Primary,
    Worktree { id: WorktreeId },
}

impl EditCheckout {
    /// The checkout of a panel bound to `worktree`.
    pub fn of(worktree: Option<&WorktreeId>) -> Self {
        worktree.map_or(Self::Primary, |id| Self::Worktree { id: id.clone() })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditHistoryRequest {
    /// Restrict history to one checkout; absent for the whole workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<EditCheckout>,
    /// Restrict history to one terminal, including a closed one.
    pub source: Option<PanelId>,
    pub before: Option<u64>,
    pub limit: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditHistoryPage {
    pub cursor: EditHistoryCursor,
    /// Newest records first; listing carries no captured file contents.
    pub records: Vec<RecordedEdit>,
    pub next: Option<u64>,
    /// Some stored records could not be read. They stay on disk.
    pub incomplete: bool,
    /// Lines changed per terminal over every record the request's checkout and
    /// source admit (legacy `changedLinesByPanel`); terminals without changed
    /// lines are left out.
    #[serde(default)]
    pub lines: Vec<SourceLines>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceLines {
    pub source: PanelId,
    pub additions: u64,
    pub deletions: u64,
}

/// The terminals that changed something last, at most.
pub const MAX_EDIT_LINE_SOURCES: usize = 1024;

impl EditHistoryPage {
    /// Changed-line totals are per distinct valid source and never empty.
    pub fn valid_lines(&self, request: &EditHistoryRequest) -> bool {
        self.lines.len() <= MAX_EDIT_LINE_SOURCES
            && self.lines.iter().enumerate().all(|(index, lines)| {
                (lines.additions, lines.deletions) != (0, 0)
                    && request
                        .source
                        .as_ref()
                        .is_none_or(|source| *source == lines.source)
                    && self.lines[..index]
                        .iter()
                        .all(|other| other.source != lines.source)
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditHistoryCursor {
    pub epoch: EpochId,
    /// Workspace-wide revision covering captured edits and what Git shows of them.
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditHistoryPoll {
    pub page: EditHistoryRequest,
    pub after: EditHistoryCursor,
}

/// Asks for the recorded edits that came or changed after a cursor. A reader
/// that keeps every record follows the whole history this way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditChangesRequest {
    /// Restrict the records to one checkout; absent for the whole workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<EditCheckout>,
    /// Absent for the history from its beginning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<EditHistoryCursor>,
    /// Look at Git first instead of answering what is known now.
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditChanges {
    /// Where the next request goes on.
    pub cursor: EditHistoryCursor,
    /// Each as it is now, in the order they changed.
    pub records: Vec<RecordedEdit>,
    /// Records that are gone because their change was taken back.
    pub removed: Vec<u64>,
    /// There are more changes after `cursor` already.
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordedEdit {
    pub id: u64,
    pub source: SessionId,
    pub provider: RecordedAgent,
    pub conversation: String,
    pub turn: Option<String>,
    /// The tool that ran while the files changed. Absent where only the turn is
    /// known, and for records of older versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// When the files changed, in milliseconds since the epoch. Records of older
    /// versions have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    /// Pull request associated with the verified checkout when the edit was captured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<u32>,
    /// The source panel's title, kept after that panel closes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_title: Option<String>,
    pub files: Vec<EditFile>,
}

impl RecordedEdit {
    /// The one commit that contains every file of this edit.
    pub fn commit(&self) -> Option<&EditCommit> {
        let commit = self.files.first()?.commit.as_ref()?;
        self.files
            .iter()
            .all(|file| {
                let other = file.commit.as_ref();
                other.is_some_and(|other| other.id == commit.id)
            })
            .then_some(commit)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditFile {
    pub changed: ChangedFile,
    pub coverage: EditCoverage,
    /// Another agent was also running a tool when this was written; it is
    /// listed for both.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ambiguous: bool,
    /// Lines added and removed; absent when they are not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additions: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<u32>,
    /// The commit that contains this change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<EditCommit>,
    /// The change is in the working copy or the index and in no commit.
    #[serde(default)]
    pub uncommitted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditCommit {
    pub id: String,
    /// The first line of its message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Its commit time in milliseconds since the epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<i64>,
}

pub const MAX_EDIT_COMMIT_MESSAGE_BYTES: usize = 768;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EditCoverage {
    /// The change with its real line numbers.
    Patch,
    /// Text a tool reported to an older version. Its place in the file is not
    /// known.
    Fragment,
    /// The file changed, but its text is not known: it is binary, too large or
    /// filtered by Git.
    Unavailable,
}

/// The prompt that asks an agent to review every retained edit of a scope.
/// It fits an agent launch; a larger scope is refused, never shortened.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewPromptRequest {
    /// One checkout; absent for the whole workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<EditCheckout>,
    /// One terminal, including a closed one; absent for all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<PanelId>,
    /// The terminals of a canvas area; absent for all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub among: Option<BTreeSet<PanelId>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditDiffRequest {
    pub record: u64,
    pub path: FilePath,
    /// Zero-based page of [`EDIT_DIFF_PAGE_ROWS`] lines.
    #[serde(default)]
    pub page: u32,
}

/// Where a piece of a diff page is in the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditSection {
    /// Its first line on each side of the page, zero-based.
    pub old: u32,
    pub new: u32,
    /// The one-based numbers of those lines in the file.
    pub old_start: u32,
    pub new_start: u32,
}

/// One page of a recorded change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditDiff {
    pub file: EditFile,
    pub page: u32,
    /// Zero when the change has no text to show.
    pub pages: u32,
    pub fragment: Option<FileDiff>,
    /// Only for [`EditCoverage::Patch`].
    #[serde(default)]
    pub sections: Vec<EditSection>,
}
