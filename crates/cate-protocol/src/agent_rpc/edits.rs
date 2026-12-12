use crate::{
    file_rpc::FilePath,
    repository_rpc::{ChangedFile, FileDiff},
    terminal_rpc::SessionId,
};
use cate_model::{EpochId, RecordedAgent, WorktreeId};
use serde::{Deserialize, Serialize};

pub const MAX_EDIT_HISTORY_PAGE: u16 = 8;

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
    /// Restrict history to one exact terminal session, including a closed one.
    pub source: Option<SessionId>,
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
    /// Older workspace history was evicted under the retention limit.
    pub truncated: bool,
    /// Lines changed per terminal session over every retained record the
    /// request's checkout and source admit (legacy `changedLinesByPanel`); sessions
    /// without changed lines are left out.
    #[serde(default)]
    pub lines: Vec<SourceLines>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceLines {
    pub source: SessionId,
    pub additions: u64,
    pub deletions: u64,
}

/// At most one entry per retained record.
pub const MAX_EDIT_LINE_SOURCES: usize = 128;

impl EditHistoryPage {
    /// Changed-line totals are per distinct valid source and never empty.
    pub fn valid_lines(&self, request: &EditHistoryRequest) -> bool {
        self.lines.len() <= MAX_EDIT_LINE_SOURCES
            && self.lines.iter().enumerate().all(|(index, lines)| {
                lines.source.valid()
                    && (lines.additions, lines.deletions) != (0, 0)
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
    /// Workspace-wide revision covering captured edits and verified associations.
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditHistoryPoll {
    pub page: EditHistoryRequest,
    pub after: EditHistoryCursor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordedEdit {
    pub id: u64,
    pub source: SessionId,
    pub provider: RecordedAgent,
    pub conversation: String,
    pub turn: Option<String>,
    /// Pull request associated with the verified checkout when the edit was captured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<u32>,
    /// The source panel's title, kept after that panel closes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_title: Option<String>,
    /// A verified Git commit matching the retained file contribution.
    pub matching_commit: Option<String>,
    pub files: Vec<EditFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditFile {
    pub changed: ChangedFile,
    pub coverage: EditCoverage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EditCoverage {
    /// Tool-reported text. Line offsets refer to these fragments.
    Fragment,
    /// The tool names the file but supplies insufficient text to show it.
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
    /// One exact terminal session, including a closed one; absent for all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditDiffRequest {
    pub record: u64,
    pub path: FilePath,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditDiff {
    pub file: EditFile,
    pub fragment: Option<FileDiff>,
}
