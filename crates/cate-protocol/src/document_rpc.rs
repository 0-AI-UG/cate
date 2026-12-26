use crate::{DocumentCommandError, DocumentEvent, DocumentSnapshot};
use cate_model::PanelId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_DOCUMENT_UPLOAD_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_DOCUMENT_HISTORY_CHANGES: usize = 64;
pub const MAX_DOCUMENT_HISTORY_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_DOCUMENT_BULK_BYTES: u64 = 20 * 1024 * 1024;

crate::rpc::methods! {
    include [Version: crate::api::Version];
    PrepareUpload, PREPARE_UPLOAD, "document.prepareUpload",
        DocumentUploadRequest => DocumentRpcResult<crate::BulkHandle>, Workspace, 5000;
    ApplyUpload, APPLY_UPLOAD, "document.applyUpload",
        crate::BulkHandle => DocumentRpcResult<crate::DocumentAck>, Workspace, 5000;
    ReleaseBulk, RELEASE_BULK, "document.releaseBulk",
        crate::BulkHandle => bool, Workspace, 1000;
    Snapshot, SNAPSHOT, "document.snapshot",
        () => DocumentRpcResult<DocumentSnapshot>, Workspace, 5000;
    Apply, APPLY, "document.apply",
        crate::DocumentMutation => DocumentRpcResult<crate::DocumentAck>, Workspace, 5000;
    PrepareClose, PREPARE_CLOSE, "document.prepareClose",
        ClosePreparation => DocumentRpcResult<Vec<CloseBlocker>>, Workspace, 5000;
    Flush, FLUSH, "document.flush",
        () => DocumentRpcResult<u64>, Workspace, 10000;
    Resume, RESUME, "document.resume",
        DocumentResumeRequest => DocumentRpcResult<DocumentResumed>, Workspace, 5000;
    Subscribe, SUBSCRIBE, "document.subscribe",
        DocumentSubscriptionRequest => DocumentRpcResult<DocumentSubscribed>, Workspace, 5000;
    Poll, POLL, "document.poll",
        DocumentPollRequest => DocumentPollReply, Workspace, 30000;
    Unsubscribe, UNSUBSCRIBE, "document.unsubscribe",
        DocumentSubscriptionRequest => bool, Workspace, 1000;
}

/// A dispatched domain operation can reject without losing its typed reason.
/// Scope, method/parameter, deadline and framing errors use the outer RPC error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum DocumentRpcResult<T> {
    Value(T),
    /// Verified JSON encoding of T, fetched on a dedicated resource stream.
    Bulk(crate::BulkHandle),
    Rejected(DocumentCommandError),
}
impl<T> From<Result<T, DocumentCommandError>> for DocumentRpcResult<T> {
    fn from(result: Result<T, DocumentCommandError>) -> Self {
        match result {
            Ok(value) => Self::Value(value),
            Err(error) => Self::Rejected(error),
        }
    }
}

/// Every panel one close would remove, including those on a canvas it removes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosePreparation {
    pub panels: Vec<PanelId>,
}

/// Work a close would end. The removal is refused unless its batch discards
/// the panel with this exact `stamp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloseBlocker {
    pub panel: PanelId,
    pub work: ClosingWork,
    /// Identifies this work: the same for two Editors of one file, different
    /// once another program runs or the text changes.
    pub stamp: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum ClosingWork {
    /// A terminal runs this program, unnamed when its name cannot be read.
    /// `agent` is set for an agent Cate started there, which goes along when
    /// the terminal changes checkout.
    Program {
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<ClosingAgent>,
    },
    /// No Editor outside the close shows this panel's unsaved file.
    UnsavedFile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosingAgent {
    pub name: String,
    /// At its prompt, so that moving it interrupts nothing.
    pub ready: bool,
    /// Its conversation continues where it moves to.
    pub resumes: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentSubscriptionRequest {
    pub subscription: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentUploadRequest {
    pub upload: u64,
    pub length: u64,
    pub sha256: [u8; 32],
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentPollRequest {
    pub subscription: u64,
    pub after: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentSubscribed<S = DocumentSnapshot> {
    pub subscription: u64,
    pub snapshot: S,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "camelCase", deny_unknown_fields)]
pub enum DocumentFeedFailure {
    Lagged { missed: u64 },
    Stopped,
    TooLarge,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum DocumentFeedItem {
    /// Verified JSON DocumentPollReply with an Event item and this same cursor.
    Bulk(crate::BulkHandle),
    Event(DocumentEvent),
    Idle,
    ResyncRequired(DocumentFeedFailure),
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentPollReply {
    pub subscription: u64,
    pub cursor: u64,
    pub item: DocumentFeedItem,
}

/// A cached revision is meaningful only within its runtime epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentResumeRequest {
    pub subscription: u64,
    pub epoch: cate_model::EpochId,
    pub after: u64,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentChanges {
    pub epoch: cate_model::EpochId,
    pub after: u64,
    pub sequence: u64,
    pub durable_through: u64,
    /// Applied events only, strictly contiguous after the requested revision.
    pub changes: Vec<DocumentEvent>,
    pub warnings: Vec<crate::DocumentWarning>,
    pub persistence_problem: Option<crate::PersistenceProblem>,
    /// Latest positions for Editor files in the reconciled document.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub editor_reveals: BTreeMap<PanelId, crate::EditorRevealPosition>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum DocumentResumeState<S = DocumentSnapshot, C = DocumentChanges> {
    Snapshot(S),
    Changes(C),
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentResumed<S = DocumentSnapshot, C = DocumentChanges> {
    pub subscription: u64,
    pub state: DocumentResumeState<S, C>,
}
