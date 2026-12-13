use super::{DesktopNavigation, DesktopWindowRequest, DesktopWorkspaceConnection};
use cate_client::ReconnectState;
use cate_protocol::runtime_rpc::{Readiness, RunningWork, StopStatus, UpdateOutcome};
use std::{io, num::NonZeroU64};

/// A runtime stop shown for one workspace window and connection attempt.
pub struct DesktopRuntimeStop {
    window: DesktopWindowRequest,
    state: ReconnectState,
    status: StopStatus,
    work: Vec<RunningWork>,
}

impl DesktopRuntimeStop {
    pub fn readiness(&self) -> Readiness {
        self.status.readiness
    }

    pub fn clients(&self) -> u32 {
        self.status.clients
    }

    pub fn busy(&self) -> bool {
        self.status.busy
    }

    /// What runs now and ends with the runtime.
    pub fn work(&self) -> &[RunningWork] {
        &self.work
    }

    pub async fn withdrawn(&mut self) {
        self.window.withdrawn().await;
    }
}

impl DesktopWorkspaceConnection {
    pub async fn request_runtime_stop(
        &mut self,
        navigation: &mut DesktopNavigation,
        window: NonZeroU64,
    ) -> io::Result<DesktopRuntimeStop> {
        let scope = navigation.request_scope(window).ok_or_else(expired)?;
        if !scope.is_active() || !self.matches_workspace(scope.workspace()) {
            return Err(expired());
        }
        let client = self.client_mut().ok_or_else(expired)?;
        let state = client.state();
        let status = client.runtime_stop_readiness().await?;
        let work = client
            .leave_outcome()
            .await
            .map_or_else(Vec::new, |outcome| outcome.work);
        if client.state() != state || !scope.is_active() {
            return Err(expired());
        }
        Ok(DesktopRuntimeStop {
            window: scope,
            state,
            status,
            work,
        })
    }

    /// Stops a runtime whose stop names no work, without a question. Answers
    /// busy, and stops nothing, when work started meanwhile.
    pub async fn stop_without_work(
        &mut self,
        mut current: DesktopRuntimeStop,
    ) -> io::Result<UpdateOutcome> {
        current.status.busy = false;
        self.answer_runtime_stop(current, true)
            .await?
            .ok_or_else(expired)
    }

    /// Committed means the runtime acknowledged the durable stop. After a lost
    /// acknowledgement, the reconnect driver can observe the durable record.
    pub async fn answer_runtime_stop(
        &mut self,
        displayed: DesktopRuntimeStop,
        approved: bool,
    ) -> io::Result<Option<UpdateOutcome>> {
        if !displayed.window.is_active() || !self.matches_workspace(displayed.window.workspace()) {
            return Err(expired());
        }
        let client = self.client_mut().ok_or_else(expired)?;
        if client.state() != displayed.state {
            return Err(expired());
        }
        if !approved {
            return Ok(None);
        }
        client
            .commit_runtime_stop(&displayed.status, &displayed.window)
            .await
            .map(Some)
    }
}

fn expired() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "runtime stop window request expired",
    )
}
