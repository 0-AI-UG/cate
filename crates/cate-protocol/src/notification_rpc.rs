use crate::PersistenceProblem;
use cate_model::EpochId;
use serde::{Deserialize, Serialize};

crate::rpc::methods! {
    include [];
    Poll, POLL, "notifications.poll", PollRequest => NotificationSnapshot, Workspace, 30000;
}

pub const MAX_WORKSPACE_WARNINGS: usize = 16;
/// The newest sent messages a runtime keeps, for clients that read late.
pub const MAX_SENT_MESSAGES: usize = 16;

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
    /// What was sent with `cate notify`, oldest first. A client tells the
    /// ones it did not read before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<SentMessage>,
}

/// A message somebody sent the person on purpose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SentMessage {
    /// Its own: every message stands beside the others.
    pub id: String,
    /// Where it came from.
    pub panel: cate_model::PanelId,
    pub title: String,
    pub body: String,
}

impl SentMessage {
    /// The event kind a notification and a push name.
    pub const EVENT: &str = "message.sent";

    /// What it is about, for the id a device files it under.
    pub fn subject(&self) -> String {
        format!("msg.{}", self.id)
    }
}

impl WorkspaceWarning {
    /// The title and words the person is told, by a client or a push.
    pub fn notice(self, reset: Option<&ResetFile>) -> (String, String) {
        if let Some(ResetFile { kept, .. }) = reset
            && self == Self::DraftsQuarantined
        {
            return (
                "Unsaved changes could not be read".into(),
                format!(
                    "The workspace opened without its unsaved files. They were kept as {kept}."
                ),
            );
        }
        if let Some(ResetFile { file, kept, .. }) = reset {
            return (
                "A Cate file could not be read".into(),
                format!(
                    "{file} was reset to its defaults. The unreadable file was kept as {kept}."
                ),
            );
        }
        let (title, body) = match self {
            Self::DocumentQuarantined => (
                "Workspace document quarantined",
                "Cate preserved the unreadable workspace document for recovery.",
            ),
            Self::DocumentOfOtherFormat { format } => {
                return (
                    "The workspace starts empty".into(),
                    format!(
                        "Another version of Cate wrote its panels. They were kept as document.json.format-{format}. Your project files are not touched."
                    ),
                );
            }
            Self::DocumentPersistenceBlocked { problem } => (
                "Workspace saving was interrupted",
                match problem {
                    PersistenceProblem::ExternalEdit => {
                        "The workspace document changed outside Cate."
                    }
                    PersistenceProblem::Io => "Cate could not write the workspace document.",
                    PersistenceProblem::UncertainDurability => {
                        "Cate could not verify that the workspace document was saved."
                    }
                },
            ),
            Self::SettingsQuarantined => (
                "Workspace settings quarantined",
                "Cate preserved the unreadable workspace settings. Cate API access stays off until the settings file is valid again.",
            ),
            Self::DraftsQuarantined => (
                "Unsaved changes could not be read",
                "The workspace opened without its unsaved files. Your saved files are not touched.",
            ),
            Self::AgentNotMoved { provider } => {
                return (
                    format!(
                        "{} could not move to the other worktree",
                        provider.definition().display_name
                    ),
                    "Its session is kept.".into(),
                );
            }
        };
        (title.into(), body.into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResetFile {
    /// The warning that tells of it.
    pub warning: WorkspaceWarning,
    pub file: String,
    pub kept: String,
}
