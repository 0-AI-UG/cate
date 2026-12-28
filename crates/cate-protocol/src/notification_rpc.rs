use crate::PersistenceProblem;
use cate_model::EpochId;
use serde::{Deserialize, Serialize};

crate::rpc::methods! {
    include [];
    Poll, POLL, "notifications.poll", PollRequest => NotificationSnapshot, Workspace, 30000;
}

pub const MAX_WORKSPACE_WARNINGS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NotificationCursor {
    pub epoch: EpochId,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollRequest {
    /// A current cursor waits for a change or returns unchanged at the poll deadline.
    /// An omitted or different cursor returns the retained state immediately.
    pub after: Option<NotificationCursor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum WorkspaceWarning {
    DocumentQuarantined,
    /// Another version of Cate wrote the document in another format. It was
    /// kept as `document.json.format-<format>` and the workspace started empty.
    DocumentOfOtherFormat {
        format: u32,
    },
    DocumentPersistenceBlocked {
        problem: PersistenceProblem,
    },
    /// The workspace settings file was corrupt or unreadable and moved aside;
    /// Cate API access stays refused until the file is valid again.
    SettingsQuarantined,
    /// The unsaved files of the workspace could not be read. What there was is
    /// kept beside them, and the workspace opened without them.
    DraftsQuarantined,
    /// An agent whose conversation could not move to the other checkout of
    /// its terminal. The conversation is kept where it was.
    AgentNotMoved {
        provider: cate_model::AgentProvider,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NotificationSnapshot {
    pub cursor: NotificationCursor,
    /// Oldest first. Warnings remain available to subsequent connections.
    pub warnings: Vec<WorkspaceWarning>,
    /// The unreadable files this runtime reset, and where the old ones went.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reset: Vec<ResetFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResetFile {
    /// The warning that tells of it.
    pub warning: WorkspaceWarning,
    pub file: String,
    pub kept: String,
}
