//! The computer the shown workspace runs on, asked once per connection.

use super::super::background::Background;
use cate_client::{ConnectionAttempt, ReconnectState};
use cate_desktop::LocalReconnectSession;
use cate_protocol::runtime_rpc::{Machine, RuntimeMachine};
use std::sync::Arc;
use tokio::sync::Notify;

#[derive(Default)]
pub(super) struct ShownMachine {
    asked: Option<ConnectionAttempt>,
    asking: Background<Option<RuntimeMachine>>,
    known: Option<RuntimeMachine>,
}

impl ShownMachine {
    pub fn known(&self) -> Option<&RuntimeMachine> {
        self.known.as_ref()
    }

    /// True when a new answer arrived. The last one stays until then.
    pub fn reconcile(
        &mut self,
        client: Option<&LocalReconnectSession>,
        ended: &Arc<Notify>,
    ) -> bool {
        if let Some(client) = client
            && let ReconnectState::Live { attempt } = client.state()
            && self.asked != Some(attempt)
        {
            self.asked = Some(attempt);
            let requests = client.repository_requests();
            self.asking.start(
                ended,
                async move { requests.call::<Machine>(&()).await.ok() },
            );
        }
        match self.asking.take().flatten() {
            Some(machine) => {
                self.known = Some(machine);
                true
            }
            None => false,
        }
    }
}
