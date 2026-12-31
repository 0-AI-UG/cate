use cate_model::EpochId;
use cate_protocol::{
    Reply, RpcError, RpcErrorCode, RpcMethod,
    notification_rpc::{
        self as rpc, MAX_SENT_MESSAGES, MAX_WORKSPACE_WARNINGS, NotificationCursor,
        NotificationSnapshot, ResetFile, SentMessage, WorkspaceWarning,
    },
    push::{MAX_PUSH_BODY_CHARS, MAX_PUSH_TITLE_CHARS},
};
use cate_transport::RpcRequest;
use std::path::Path;
use std::time::Duration;
use tokio::sync::{Mutex, watch};

const POLL_WAIT: Duration = Duration::from_secs(25);

/// Runtime-owned projection of the retained warnings published by workspace owners.
#[derive(Clone)]
pub(crate) struct WorkspaceNotifications {
    warnings: watch::Sender<NotificationSnapshot>,
}

impl WorkspaceNotifications {
    pub(crate) fn new(epoch: EpochId) -> Self {
        let (warnings, _) = watch::channel(NotificationSnapshot {
            cursor: NotificationCursor { epoch, revision: 0 },
            warnings: Vec::new(),
            reset: Vec::new(),
            messages: Vec::new(),
        });
        Self { warnings }
    }

    /// The kept warnings and their changes, for pushes.
    pub(crate) fn watch(&self) -> watch::Receiver<NotificationSnapshot> {
        self.warnings.subscribe()
    }

    pub(crate) fn publish(&self, warning: WorkspaceWarning) {
        self.warnings.send_if_modified(|snapshot| {
            if snapshot.warnings.contains(&warning) {
                return false;
            }
            let Some(revision) = snapshot.cursor.revision.checked_add(1) else {
                return false;
            };
            if snapshot.warnings.len() == MAX_WORKSPACE_WARNINGS {
                snapshot.warnings.remove(0);
            }
            snapshot.warnings.push(warning);
            snapshot.cursor.revision = revision;
            true
        });
    }

    /// What `cate notify` sends from `panel`.
    pub(crate) fn send(
        &self,
        panel: cate_model::PanelId,
        title: &str,
        body: &str,
    ) -> Result<(), getrandom::Error> {
        // Short: a device's id for it takes 64 characters.
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let message = SentMessage {
            id: id.iter().map(|byte| format!("{byte:02x}")).collect(),
            panel,
            title: title.chars().take(MAX_PUSH_TITLE_CHARS).collect(),
            body: body.chars().take(MAX_PUSH_BODY_CHARS).collect(),
        };
        self.warnings.send_modify(|snapshot| {
            if snapshot.messages.len() == MAX_SENT_MESSAGES {
                snapshot.messages.remove(0);
            }
            snapshot.messages.push(message);
            snapshot.cursor.revision = snapshot.cursor.revision.saturating_add(1);
        });
        Ok(())
    }

    /// Publish a warning about a state file that was reset, with where the
    /// unreadable one was kept.
    pub(crate) fn publish_reset(&self, warning: WorkspaceWarning, file: &str, kept: &Path) {
        self.warnings.send_modify(|snapshot| {
            snapshot.reset.retain(|reset| reset.warning != warning);
            snapshot.reset.push(ResetFile {
                warning,
                file: kept.with_file_name(file).display().to_string(),
                kept: kept.display().to_string(),
            });
            snapshot.cursor.revision = snapshot.cursor.revision.saturating_add(1);
            if !snapshot.warnings.contains(&warning) {
                if snapshot.warnings.len() == MAX_WORKSPACE_WARNINGS {
                    snapshot.warnings.remove(0);
                }
                snapshot.warnings.push(warning);
            }
        });
    }

    /// Withdraw a warning whose condition no longer holds.
    pub(crate) fn retract(&self, warning: WorkspaceWarning) {
        self.warnings.send_if_modified(|snapshot| {
            let Some(index) = snapshot.warnings.iter().position(|kept| *kept == warning) else {
                return false;
            };
            let Some(revision) = snapshot.cursor.revision.checked_add(1) else {
                return false;
            };
            snapshot.warnings.remove(index);
            snapshot.reset.retain(|reset| reset.warning != warning);
            snapshot.cursor.revision = revision;
            true
        });
    }

    #[cfg(test)]
    pub(crate) fn warnings(&self) -> Vec<WorkspaceWarning> {
        self.warnings.borrow().warnings.clone()
    }

    pub(crate) fn service(&self) -> NotificationService {
        NotificationService {
            notifications: self.clone(),
            polling: Mutex::new(()),
        }
    }

    async fn poll(&self, after: Option<NotificationCursor>) -> NotificationSnapshot {
        let mut changes = self.warnings.subscribe();
        if let Ok(Ok(snapshot)) = tokio::time::timeout(
            POLL_WAIT,
            changes.wait_for(|snapshot| after.as_ref() != Some(&snapshot.cursor)),
        )
        .await
        {
            return snapshot.clone();
        }
        changes.borrow().clone()
    }
}

/// One poll gate for each workspace-admitted control connection.
pub(crate) struct NotificationService {
    notifications: WorkspaceNotifications,
    polling: Mutex<()>,
}

impl NotificationService {
    pub(crate) async fn call(&self, request: RpcRequest) -> Reply {
        let input = match rpc::Call::decode(request.method, request.params) {
            Ok(rpc::Call::Poll(input)) => input,
            Err(error) => return Reply::Error(error),
        };
        let Ok(_poll) = self.polling.try_lock() else {
            return Reply::Error(RpcError {
                code: RpcErrorCode::Conflict,
                message: "workspace notification poll already pending".into(),
            });
        };
        rpc::Poll::reply(&self.notifications.poll(input.after).await).unwrap_or_else(|_| {
            Reply::Error(RpcError {
                code: RpcErrorCode::Internal,
                message: "could not encode workspace notifications".into(),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::{PersistenceProblem, notification_rpc::PollRequest};
    use std::{future::Future, pin::pin, task::Poll};

    fn epoch(id: &str) -> EpochId {
        EpochId::new(id).unwrap()
    }

    fn request(after: Option<NotificationCursor>) -> RpcRequest {
        RpcRequest {
            id: 1,
            method: rpc::POLL,
            params: serde_json::to_value(PollRequest { after }).unwrap(),
        }
    }

    fn snapshot(reply: Reply) -> NotificationSnapshot {
        let Reply::Ok(value) = reply else {
            panic!("notification snapshot failed: {reply:?}");
        };
        rpc::Poll::decode_output(value).unwrap()
    }

    #[test]
    fn retracting_a_warning_advances_the_cursor_once() {
        let owner = WorkspaceNotifications::new(epoch("runtime"));
        let blocked = WorkspaceWarning::DocumentPersistenceBlocked {
            problem: PersistenceProblem::Io,
        };
        owner.publish(WorkspaceWarning::DocumentQuarantined);
        owner.publish(blocked);
        owner.retract(blocked);
        owner.retract(blocked);
        let snapshot = owner.warnings.borrow().clone();
        assert_eq!(snapshot.cursor.revision, 3);
        assert_eq!(snapshot.warnings, [WorkspaceWarning::DocumentQuarantined]);
    }

    #[tokio::test(start_paused = true)]
    async fn retains_warnings_before_connect_and_recovers_from_another_epoch() {
        let owner = WorkspaceNotifications::new(epoch("runtime-one"));
        let quarantine = WorkspaceWarning::DocumentQuarantined;
        let blocked = WorkspaceWarning::DocumentPersistenceBlocked {
            problem: PersistenceProblem::ExternalEdit,
        };
        owner.publish(quarantine);
        owner.publish(quarantine);
        owner.publish(blocked);

        let service = owner.service();
        let first = snapshot(service.call(request(None)).await);
        assert_eq!(first.cursor.epoch, epoch("runtime-one"));
        assert_eq!(first.cursor.revision, 2);
        assert_eq!(first.warnings, [quarantine, blocked]);
        assert_eq!(
            snapshot(
                owner
                    .service()
                    .call(request(Some(NotificationCursor {
                        epoch: epoch("previous-runtime"),
                        revision: first.cursor.revision,
                    })))
                    .await
            ),
            first,
        );
    }

    #[tokio::test(start_paused = true)]
    async fn polls_wake_for_new_warnings_coalesce_duplicates_and_release_after_timeout() {
        let owner = WorkspaceNotifications::new(epoch("workspace"));
        let service = owner.service();
        let empty = snapshot(service.call(request(None)).await);
        assert_eq!(empty.cursor.revision, 0);
        assert!(empty.warnings.is_empty());

        let mut pending = pin!(service.call(request(Some(empty.cursor.clone()))));
        assert!(
            std::future::poll_fn(|cx| Poll::Ready(pending.as_mut().poll(cx)))
                .await
                .is_pending()
        );
        assert!(matches!(
            service.call(request(None)).await,
            Reply::Error(RpcError {
                code: RpcErrorCode::Conflict,
                ..
            })
        ));
        // A different control connection is independent of the pending poll.
        assert_eq!(snapshot(owner.service().call(request(None)).await), empty);

        let warning = WorkspaceWarning::DocumentQuarantined;
        owner.publish(warning);
        let live = snapshot(pending.await);
        assert_eq!(live.cursor.revision, 1);
        assert_eq!(live.warnings, [warning]);

        let mut pending = pin!(service.call(request(Some(live.cursor.clone()))));
        assert!(
            std::future::poll_fn(|cx| Poll::Ready(pending.as_mut().poll(cx)))
                .await
                .is_pending()
        );
        owner.publish(warning);
        assert!(
            std::future::poll_fn(|cx| Poll::Ready(pending.as_mut().poll(cx)))
                .await
                .is_pending()
        );
        tokio::time::advance(POLL_WAIT).await;
        assert_eq!(snapshot(pending.await), live);
        {
            let mut cancelled = pin!(service.call(request(Some(live.cursor.clone()))));
            assert!(
                std::future::poll_fn(|cx| Poll::Ready(cancelled.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
        }
        assert_eq!(snapshot(service.call(request(None)).await), live);
    }
}
