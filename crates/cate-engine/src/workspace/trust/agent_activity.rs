use super::{TrustError, TrustHandle};
use cate_protocol::agent_rpc::{ActivityCursor, ActivitySnapshot};
use std::{sync::atomic::Ordering, time::Duration};

impl TrustHandle {
    pub(crate) fn agent_activity(&self) -> Result<ActivitySnapshot, TrustError> {
        if !self.inner.accepting.load(Ordering::Acquire) {
            return Err(TrustError::Stopped);
        }
        self.inner
            .agent_activity
            .borrow()
            .clone()
            .ok_or(TrustError::Exhausted)
    }

    pub(crate) async fn poll_agent_activity(
        &self,
        after: ActivityCursor,
    ) -> Result<ActivitySnapshot, TrustError> {
        let mut updates = self.inner.agent_activity.subscribe();
        let current = self.agent_activity()?;
        if after.epoch != current.cursor.epoch || after.revision < current.cursor.revision {
            return Ok(current);
        }
        if after.revision > current.cursor.revision {
            return Err(TrustError::Conflict);
        }
        let changed = updates.wait_for(|snapshot| {
            !self.inner.accepting.load(Ordering::Acquire)
                || snapshot
                    .as_ref()
                    .is_none_or(|snapshot| snapshot.cursor != after)
        });
        if let Ok(Err(_)) = tokio::time::timeout(Duration::from_secs(25), changed).await {
            return Err(TrustError::Stopped);
        }
        self.agent_activity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path, sync::Arc};
    use tokio::time::Instant;

    #[tokio::test(start_paused = true)]
    async fn unchanged_activity_returns_at_the_heartbeat_and_future_revision_conflicts() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        fs::create_dir(&root).unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let owner = endpoint
            .open_trust(crate::workspace::SettingsView::defaults())
            .await
            .unwrap();
        let handle = owner.handle();
        let empty = handle.agent_activity().unwrap();
        let start = Instant::now();
        assert_eq!(
            handle
                .poll_agent_activity(empty.cursor.clone())
                .await
                .unwrap(),
            empty
        );
        assert_eq!(start.elapsed(), Duration::from_secs(25));
        assert_eq!(
            handle
                .poll_agent_activity(ActivityCursor {
                    revision: empty.cursor.revision + 1,
                    ..empty.cursor.clone()
                })
                .await,
            Err(TrustError::Conflict)
        );
        let observing = tokio::spawn(async move { handle.poll_agent_activity(empty.cursor).await });
        tokio::task::yield_now().await;
        owner.shutdown().await.unwrap();
        assert_eq!(observing.await.unwrap(), Err(TrustError::Stopped));
    }
}
