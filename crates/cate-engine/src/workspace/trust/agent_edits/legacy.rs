//! The single file that held at most 128 recorded edits before each record
//! had its own.

use super::{Edit, StoredFile, valid_path};
use crate::repository::{patch::Patch, patch_history};
use cate_foundation::{JsonStore, StoreError};
use cate_model::{RecordedAgent, WorktreeId};
use cate_protocol::{
    agent_rpc::{EditCommit, EditCoverage},
    repository_rpc::{ChangedFile, DiffSide, FileDiff},
    terminal_rpc::SessionId,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(super) const FILE: &str = "agent-edits.json";
const MAX_BYTES: usize = 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct History {
    format: u32,
    records: Vec<Record>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    id: u64,
    source: SessionId,
    provider: RecordedAgent,
    conversation: String,
    turn: Option<String>,
    tool: String,
    files: Vec<File>,
    #[serde(default)]
    pull_request: Option<u32>,
    #[serde(default)]
    attribution: Option<Attribution>,
    #[serde(default)]
    source_title: Option<String>,
    #[serde(default)]
    worktree: Option<WorktreeId>,
}

#[derive(Serialize, Deserialize)]
struct File {
    file: Changed,
    fragment: Option<FileDiff>,
}

#[derive(Serialize, Deserialize)]
struct Changed {
    changed: ChangedFile,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Attribution {
    /// Where and at which commit the edit was seen in the working copy.
    Candidate(Value),
    Matched(String),
}

/// `None` when there is no such file. Fails when it cannot be read.
pub(super) fn read(path: &Path) -> Result<Option<Vec<Edit>>, StoreError> {
    let store = JsonStore::<History>::new(path, MAX_BYTES, |history| history.format == 1)?;
    let Some(history) = store.read_only()? else {
        return Ok(None);
    };
    history
        .records
        .into_iter()
        .map(|record| Some(record.into_edit()).filter(Edit::valid))
        .collect::<Option<_>>()
        .map(Some)
        .ok_or(StoreError::InvalidValue)
}

impl Record {
    /// These records have no time. Their text is a fragment without a place.
    fn into_edit(self) -> Edit {
        let (mut base, mut checkout, mut commit) = (None, None, None);
        match self.attribution {
            Some(Attribution::Candidate(seen)) => {
                base = seen["head"]
                    .as_str()
                    .filter(|head| patch_history::valid_commit(head))
                    .map(str::to_owned);
                checkout = Some(PathBuf::from(
                    seen["linked"]["relative"].as_str().unwrap_or_default(),
                ));
            }
            Some(Attribution::Matched(id)) => {
                commit = Some(EditCommit {
                    id,
                    message: None,
                    date: None,
                });
            }
            None => {}
        }
        let text = |side: DiffSide| match side {
            DiffSide::Missing => Some(String::new()),
            DiffSide::Text { text } => Some(text),
            _ => None,
        };
        let files = self
            .files
            .into_iter()
            .filter(|file| valid_path(&file.file.changed.path))
            .map(|file| {
                let patch = file
                    .fragment
                    .and_then(|fragment| {
                        Some(Patch::fragment(&text(fragment.old)?, &text(fragment.new)?))
                    })
                    .filter(Patch::changes_lines);
                StoredFile {
                    checkout: checkout.clone(),
                    base: base.clone(),
                    commit: commit.clone(),
                    ..StoredFile::new(file.file.changed, EditCoverage::Fragment, patch)
                }
            })
            .collect();
        Edit {
            id: self.id,
            source: self.source,
            provider: self.provider,
            conversation: self.conversation,
            turn: self.turn,
            tool: self.tool,
            tool_name: None,
            created_at: None,
            files,
            pull_request: self.pull_request,
            source_title: self.source_title,
            worktree: self.worktree,
        }
    }
}
