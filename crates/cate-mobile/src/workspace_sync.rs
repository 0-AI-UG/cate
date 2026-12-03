use crate::{MobileNavigation, MobileWorkspaceControl, MobileWorkspaceOpen};
use cate_client::{DocumentConnectionId, WorkspaceHistoryError};
use cate_model::ClientId;
use std::{io, num::NonZeroU64, sync::Weak};

/// Initial document synchronization for one pending scene open on a negotiated transport.
/// The shell retains that transport and closes it when the open is abandoned.
pub struct MobileWorkspaceSync {
    opening: MobileWorkspaceOpen,
    control: MobileWorkspaceControl,
}

/// The shared document connection for a committed scene selection.
pub struct MobileWorkspaceSession {
    scene: NonZeroU64,
    scope: Weak<()>,
    control: MobileWorkspaceControl,
}

impl MobileWorkspaceSession {
    /// Apply one shell operation while the exact scene session is current.
    /// Inbound callbacks pass their original attachment to the shared client.
    pub fn with_control<T>(
        &mut self,
        navigation: &MobileNavigation,
        operation: impl FnOnce(&mut MobileWorkspaceControl) -> T,
    ) -> Option<T> {
        navigation
            .has_workspace_session(self.scene, &self.scope)
            .then(|| operation(&mut self.control))
    }
}

impl MobileWorkspaceOpen {
    /// Attach after the shell has negotiated a transport for this workspace.
    pub fn synchronize(self, client: ClientId) -> io::Result<MobileWorkspaceSync> {
        if !self.is_active() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "workspace open has retired",
            ));
        }
        let mut control = MobileWorkspaceControl::new(client);
        control.attach()?;
        Ok(MobileWorkspaceSync {
            opening: self,
            control,
        })
    }
}

impl MobileWorkspaceSync {
    /// Apply a transport or user operation to the exact pending open.
    pub fn with_control<T>(
        &mut self,
        operation: impl FnOnce(&mut MobileWorkspaceControl) -> T,
    ) -> Option<T> {
        self.opening
            .is_active()
            .then(|| operation(&mut self.control))
    }

    /// Abandon a failed transport or a user-cancelled open.
    pub fn cancel(self, navigation: &mut MobileNavigation) -> bool {
        navigation.cancel_workspace_open(&self.opening)
    }

    /// Commit a synchronized document and resolved trust decision for the same runtime epoch.
    /// Consuming a synchronization that is still incomplete cancels that open.
    pub fn finish(
        self,
        navigation: &mut MobileNavigation,
    ) -> Result<Option<(MobileWorkspaceSession, DocumentConnectionId)>, WorkspaceHistoryError> {
        let Some(attachment) = self.control.attachment().filter(|_| self.control.ready()) else {
            self.cancel(navigation);
            return Ok(None);
        };
        Ok(navigation
            .finish_workspace_session(self.opening)?
            .map(|(scene, scope)| {
                (
                    MobileWorkspaceSession {
                        scene,
                        scope,
                        control: self.control,
                    },
                    attachment,
                )
            }))
    }
}
