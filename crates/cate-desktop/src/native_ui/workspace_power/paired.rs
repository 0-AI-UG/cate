//! The paired devices the Availability page warns about. Share owns the same
//! requests while its dialog is open.

use super::super::workspace_share::live_binding;
use cate_client::ConnectionAttempt;
use cate_desktop::{DirectAccessCommand, DirectAccessResponse, LocalReconnectSession};
use cate_model::EpochId;
use cate_protocol::runtime_rpc::DirectAccessSnapshot;

#[derive(Default)]
pub(super) struct PairedDevices {
    connection: Option<(ConnectionAttempt, EpochId)>,
    asked: bool,
    /// The current connection answered for the open page.
    read: bool,
}

impl PairedDevices {
    /// Reads the devices again, when the page shows them.
    pub(super) fn refresh(&mut self) {
        self.read = false;
    }

    /// Follows the devices while the page is open and Share is not.
    /// `names` are those of the paired ones.
    pub(super) fn reconcile(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        page_open: bool,
        share_open: bool,
        names: &mut Vec<String>,
    ) {
        let current = client
            .as_deref()
            .and_then(live_binding)
            .map(|(attempt, epoch)| (attempt, epoch.clone()));
        if current != self.connection {
            // Share withdrew what the last connection was asked.
            *self = Self {
                connection: current,
                ..Self::default()
            };
            names.clear();
        }
        let Some(client) = client.filter(|_| self.connection.is_some()) else {
            return;
        };
        if !page_open || share_open {
            if std::mem::take(&mut self.asked) && !share_open {
                client.cancel_direct_access();
            }
            self.read = false;
            if !page_open {
                names.clear();
            }
            return;
        }
        if self.asked
            && let Some(reply) = client.take_direct_access_reply()
        {
            self.asked = false;
            *names = match reply {
                Ok(DirectAccessResponse::Snapshot(access)) => paired(&access),
                _ => Vec::new(),
            };
        }
        if !self.read && !self.asked && client.request_direct_access(DirectAccessCommand::Inspect) {
            self.asked = true;
            self.read = true;
        }
    }
}

fn paired(access: &DirectAccessSnapshot) -> Vec<String> {
    access
        .devices
        .iter()
        .filter(|device| device.paired)
        .map(|device| {
            if device.name.is_empty() {
                "A paired device".to_owned()
            } else {
                device.name.clone()
            }
        })
        .collect()
}

/// "A", "A and B", or "3 paired devices"; none without one.
pub(super) fn names(devices: &[String]) -> Option<String> {
    match devices {
        [] => None,
        [only] => Some(only.clone()),
        [first, second] => Some(format!("{first} and {second}")),
        devices => Some(format!("{} paired devices", devices.len())),
    }
}
