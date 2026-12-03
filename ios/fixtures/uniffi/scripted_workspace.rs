use crate::workspace_bridge::{WorkspaceAttachment, WorkspaceControl, WorkspaceControlError};
use cate_model::EpochId;
use cate_protocol::{
    DocumentChanges, DocumentResumeState, DocumentResumed, DocumentRpcResult, DocumentSnapshot,
    DocumentSubscribed, Message, RpcMethod, document_rpc as document, notification_rpc,
    trust_rpc::{self as trust, TrustCursor, TrustHealth, TrustSnapshot},
};
use std::sync::{Arc, Mutex};

use WorkspaceControlError::{Retired, SynchronizationFailed};

#[derive(Clone, Copy, uniffi::Enum)]
pub enum WorkspaceReplyKind {
    Document,
    Trust,
}

#[derive(uniffi::Object)]
pub struct ScriptedWorkspaceReply {
    attachment: Arc<WorkspaceAttachment>,
    kind: WorkspaceReplyKind,
    message: Message,
}

#[uniffi::export]
impl ScriptedWorkspaceReply {
    pub fn kind(&self) -> WorkspaceReplyKind {
        self.kind
    }

    pub fn deliver(&self, workspace: Arc<WorkspaceControl>) -> Result<bool, WorkspaceControlError> {
        workspace
            .with_attachment(&self.attachment, |control| {
                control
                    .receive(self.attachment.id, self.message.clone())
                    .map(|()| true)
                    .map_err(|_| SynchronizationFailed)
            })
            .unwrap_or(Ok(false))
    }
}

/// Typed fixture peer for the exact shared controllers used by the Direct probe.
#[derive(uniffi::Object)]
pub struct ScriptedWorkspacePeer {
    trust: Mutex<TrustSnapshot>,
}

#[uniffi::export]
impl ScriptedWorkspacePeer {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            trust: Mutex::new(TrustSnapshot {
                cursor: TrustCursor {
                    epoch: EpochId::new("swift-workspace-fixture").expect("fixture epoch"),
                    revision: 0,
                },
                trusted: false,
                decided: false,
                health: TrustHealth::Ready,
            }),
        })
    }

    pub fn replies(
        &self,
        workspace: Arc<WorkspaceControl>,
        attachment: Arc<WorkspaceAttachment>,
    ) -> Result<Vec<Arc<ScriptedWorkspaceReply>>, WorkspaceControlError> {
        let mut trust = self.trust.lock().map_err(|_| Retired)?;
        let requests = workspace
            .with_attachment(&attachment, |control| control.take_requests())
            .ok_or(Retired)?
            .map_err(|_| SynchronizationFailed)?;
        let mut replies = Vec::new();
        for request in requests {
            let Message::Request { id, method, params } = request else {
                continue;
            };
            let (kind, reply) = match method.as_str() {
                document::SUBSCRIBE => {
                    let request = document::Subscribe::decode_params(params)
                        .map_err(|_| SynchronizationFailed)?;
                    (
                        WorkspaceReplyKind::Document,
                        document::Subscribe::reply(&DocumentRpcResult::Value(DocumentSubscribed {
                            subscription: request.subscription,
                            snapshot: DocumentSnapshot {
                                epoch: trust.cursor.epoch.clone(),
                                sequence: 0,
                                durable_through: 0,
                                document: Default::default(),
                                client_counters: Default::default(),
                                warnings: Vec::new(),
                                persistence_problem: None,
                            },
                        })),
                    )
                }
                document::RESUME => {
                    let request = document::Resume::decode_params(params)
                        .map_err(|_| SynchronizationFailed)?;
                    if request.epoch != trust.cursor.epoch || request.after != 0 {
                        return Err(SynchronizationFailed);
                    }
                    (
                        WorkspaceReplyKind::Document,
                        document::Resume::reply(&DocumentRpcResult::Value(DocumentResumed {
                            subscription: request.subscription,
                            state: DocumentResumeState::Changes(DocumentChanges {
                                epoch: trust.cursor.epoch.clone(),
                                after: 0,
                                sequence: 0,
                                durable_through: 0,
                                changes: Vec::new(),
                                warnings: Vec::new(),
                                persistence_problem: None,
                            }),
                        })),
                    )
                }
                trust::SNAPSHOT => (WorkspaceReplyKind::Trust, trust::Snapshot::reply(&trust)),
                trust::CHANGE => {
                    let request =
                        trust::Change::decode_params(params).map_err(|_| SynchronizationFailed)?;
                    if request.expected != trust.cursor {
                        return Err(SynchronizationFailed);
                    }
                    trust.cursor.revision += 1;
                    trust.decided = true;
                    trust.trusted = request.trusted;
                    (WorkspaceReplyKind::Trust, trust::Change::reply(&trust))
                }
                document::POLL | trust::POLL | notification_rpc::POLL => continue,
                _ => return Err(SynchronizationFailed),
            };
            replies.push(Arc::new(ScriptedWorkspaceReply {
                attachment: Arc::clone(&attachment),
                kind,
                message: Message::Response {
                    id,
                    reply: reply.map_err(|_| SynchronizationFailed)?,
                },
            }));
        }
        Ok(replies)
    }
}
