//! Agent attention, read-only Editor files and agent edit Review for the
//! Swift app. Each view is bound to the attachment that opened it.

use crate::{
    MobileDiffLineKind, MobileFileContent, MobileReviewDiff, MobileReviewLoad,
    workspace_bridge::{WorkspaceAttachment, WorkspaceControl, WorkspaceControlError},
};
use cate_model::PanelId;
use cate_protocol::repository_rpc::ChangeKind;
use std::sync::Arc;

/// An agent that waits for the person in its panel's terminal.
#[derive(uniffi::Record)]
pub struct WorkspaceAgentAttention {
    pub panel: String,
    pub agent: String,
    /// It asks to approve a tool; otherwise it finished its turn.
    pub needs_permission: bool,
}

#[derive(uniffi::Object)]
pub struct WorkspaceFileView {
    id: u64,
    attachment: Arc<WorkspaceAttachment>,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceFileContent {
    Loading,
    Text { text: String },
    Binary,
    NoFile,
    LinkedCheckout,
    TooLarge,
    Failed { reason: String },
}

#[derive(uniffi::Record)]
pub struct WorkspaceFileSnapshot {
    pub path: Option<String>,
    pub content: WorkspaceFileContent,
}

#[derive(uniffi::Object)]
pub struct WorkspaceReviewView {
    id: u64,
    attachment: Arc<WorkspaceAttachment>,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceReviewLoad {
    Loading,
    Ready,
    Failed,
}

#[derive(uniffi::Record)]
pub struct WorkspaceReviewFile {
    pub path: String,
    pub change: String,
    pub has_text: bool,
}

#[derive(uniffi::Record)]
pub struct WorkspaceReviewRecord {
    pub id: u64,
    pub panel: String,
    pub agent: String,
    pub commit: Option<String>,
    pub files: Vec<WorkspaceReviewFile>,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceDiffLineKind {
    Hunk,
    Removed,
    Added,
    Note,
}

#[derive(uniffi::Record)]
pub struct WorkspaceDiffLine {
    pub kind: WorkspaceDiffLineKind,
    pub text: String,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceReviewDiffState {
    Loading,
    Lines { lines: Vec<WorkspaceDiffLine> },
    Failed,
}

#[derive(uniffi::Record)]
pub struct WorkspaceReviewDiff {
    pub record: u64,
    pub path: String,
    pub state: WorkspaceReviewDiffState,
}

#[derive(uniffi::Record)]
pub struct WorkspaceReviewSnapshot {
    pub load: WorkspaceReviewLoad,
    pub records: Vec<WorkspaceReviewRecord>,
    pub has_older: bool,
    /// Older history was dropped under the runtime's retention limit.
    pub truncated: bool,
    pub diff: Option<WorkspaceReviewDiff>,
}

fn change_name(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Added => "Added",
        ChangeKind::Deleted => "Deleted",
        ChangeKind::Modified => "Modified",
        ChangeKind::Renamed => "Renamed",
        ChangeKind::TypeChanged => "Type changed",
        ChangeKind::Conflicted => "Conflicted",
        ChangeKind::Untracked => "Untracked",
    }
}

#[uniffi::export]
impl WorkspaceControl {
    pub fn agent_attention(
        &self,
        attachment: Arc<WorkspaceAttachment>,
    ) -> Vec<WorkspaceAgentAttention> {
        self.with_attachment(&attachment, |control| {
            control
                .agent_attention()
                .into_iter()
                .map(|attention| WorkspaceAgentAttention {
                    panel: attention.panel.as_str().to_owned(),
                    agent: attention.agent.to_owned(),
                    needs_permission: attention.needs_permission,
                })
                .collect()
        })
        .unwrap_or_default()
    }

    /// Opens a read-only view of a confirmed Editor panel's file, replacing
    /// any file view opened before.
    pub fn open_file(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        panel: String,
    ) -> Result<Option<Arc<WorkspaceFileView>>, WorkspaceControlError> {
        let panel = PanelId::new(panel).map_err(|_| WorkspaceControlError::InvalidOpen)?;
        Ok(self
            .with_attachment(&attachment, |control| control.open_file(panel))
            .flatten()
            .map(|id| Arc::new(WorkspaceFileView { id, attachment })))
    }

    pub fn file_snapshot(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceFileView>,
    ) -> Option<WorkspaceFileSnapshot> {
        if !attachment.matches(&view.attachment) {
            return None;
        }
        self.with_attachment(&attachment, |control| {
            let (path, content) = control.file_snapshot(view.id)?;
            Some(WorkspaceFileSnapshot {
                path,
                content: match content {
                    MobileFileContent::Loading => WorkspaceFileContent::Loading,
                    MobileFileContent::Text(text) => {
                        WorkspaceFileContent::Text { text: text.clone() }
                    }
                    MobileFileContent::Binary => WorkspaceFileContent::Binary,
                    MobileFileContent::NoFile => WorkspaceFileContent::NoFile,
                    MobileFileContent::LinkedCheckout => WorkspaceFileContent::LinkedCheckout,
                    MobileFileContent::TooLarge => WorkspaceFileContent::TooLarge,
                    MobileFileContent::Failed(reason) => WorkspaceFileContent::Failed {
                        reason: reason.clone(),
                    },
                },
            })
        })
        .flatten()
    }

    pub fn close_file(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceFileView>,
    ) -> bool {
        attachment.matches(&view.attachment)
            && self
                .with_attachment(&attachment, |control| control.close_file(view.id))
                .unwrap_or(false)
    }

    /// Opens Review of the workspace's recorded agent edits.
    pub fn open_review(
        &self,
        attachment: Arc<WorkspaceAttachment>,
    ) -> Option<Arc<WorkspaceReviewView>> {
        self.with_attachment(&attachment, |control| control.open_review())
            .flatten()
            .map(|id| Arc::new(WorkspaceReviewView { id, attachment }))
    }

    pub fn review_snapshot(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceReviewView>,
    ) -> Option<WorkspaceReviewSnapshot> {
        if !attachment.matches(&view.attachment) {
            return None;
        }
        self.with_attachment(&attachment, |control| {
            let load = match control.review_load(view.id)? {
                MobileReviewLoad::Loading => WorkspaceReviewLoad::Loading,
                MobileReviewLoad::Ready => WorkspaceReviewLoad::Ready,
                MobileReviewLoad::Failed => WorkspaceReviewLoad::Failed,
            };
            let records = control
                .review_records(view.id)
                .into_iter()
                .map(|record| WorkspaceReviewRecord {
                    id: record.id,
                    panel: record.panel.as_str().to_owned(),
                    agent: record.agent.to_owned(),
                    commit: record.commit,
                    files: record
                        .files
                        .iter()
                        .map(|file| WorkspaceReviewFile {
                            path: crate::display_path(&file.path),
                            change: change_name(file.kind).to_owned(),
                            has_text: file.has_text,
                        })
                        .collect(),
                })
                .collect();
            let diff =
                control
                    .review_diff(view.id)
                    .map(|(record, path, diff)| WorkspaceReviewDiff {
                        record,
                        path,
                        state: match diff {
                            MobileReviewDiff::Loading => WorkspaceReviewDiffState::Loading,
                            MobileReviewDiff::Failed => WorkspaceReviewDiffState::Failed,
                            MobileReviewDiff::Lines(lines) => WorkspaceReviewDiffState::Lines {
                                lines: lines
                                    .iter()
                                    .map(|line| WorkspaceDiffLine {
                                        kind: match line.kind {
                                            MobileDiffLineKind::Hunk => WorkspaceDiffLineKind::Hunk,
                                            MobileDiffLineKind::Removed => {
                                                WorkspaceDiffLineKind::Removed
                                            }
                                            MobileDiffLineKind::Added => {
                                                WorkspaceDiffLineKind::Added
                                            }
                                            MobileDiffLineKind::Note => WorkspaceDiffLineKind::Note,
                                        },
                                        text: line.text.clone(),
                                    })
                                    .collect(),
                            },
                        },
                    });
            Some(WorkspaceReviewSnapshot {
                load,
                records,
                has_older: control.review_has_older(view.id),
                truncated: control.review_truncated(view.id),
                diff,
            })
        })
        .flatten()
    }

    pub fn load_older_review(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceReviewView>,
    ) -> bool {
        attachment.matches(&view.attachment)
            && self
                .with_attachment(&attachment, |control| control.load_older_review(view.id))
                .unwrap_or(false)
    }

    /// Reads the diff of the `file`th file of a listed record.
    pub fn show_review_diff(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceReviewView>,
        record: u64,
        file: u32,
    ) -> bool {
        attachment.matches(&view.attachment)
            && self
                .with_attachment(&attachment, |control| {
                    let path = control
                        .review_records(view.id)
                        .into_iter()
                        .find(|listed| listed.id == record)?
                        .files
                        .into_iter()
                        .nth(file as usize)?
                        .path;
                    Some(control.show_review_diff(view.id, record, path))
                })
                .flatten()
                .unwrap_or(false)
    }

    pub fn close_review(
        &self,
        attachment: Arc<WorkspaceAttachment>,
        view: Arc<WorkspaceReviewView>,
    ) -> bool {
        attachment.matches(&view.attachment)
            && self
                .with_attachment(&attachment, |control| control.close_review(view.id))
                .unwrap_or(false)
    }
}
