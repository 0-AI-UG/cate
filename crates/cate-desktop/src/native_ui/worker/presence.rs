use super::{PresenceInput, PresenceScreen};
use cate_client::{PresenceConnectionState, ReconnectState};
use cate_desktop::LocalReconnectSession;
use cate_model::EpochId;
use std::{io, sync::Arc};

#[derive(Default)]
pub(super) struct WorkspacePresence {
    connection: Option<(EpochId, u64)>,
    screen: Option<Arc<PresenceScreen>>,
    published: Option<PresenceInput>,
    interaction: u64,
}

impl WorkspacePresence {
    pub(super) fn screen(&self) -> Option<&Arc<PresenceScreen>> {
        self.screen.as_ref()
    }

    pub(super) fn reconcile(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        input: Option<&PresenceInput>,
        next_attachment: &mut u64,
    ) -> io::Result<()> {
        let Some(client) = client else {
            *self = Self::default();
            return Ok(());
        };
        client.enable_presence().map_err(io::Error::other)?;
        let Some(snapshot) = client
            .session()
            .presence()
            .filter(|presence| presence.state() == PresenceConnectionState::Live)
            .filter(|_| matches!(client.state(), ReconnectState::Live { .. }))
            .and_then(|presence| presence.projection().snapshot())
        else {
            *self = Self::default();
            return Ok(());
        };

        let identity = (snapshot.cursor.epoch.clone(), snapshot.connection);
        let same_connection = self.connection.as_ref() == Some(&identity);
        let attachment = if same_connection {
            self.screen
                .as_ref()
                .expect("current presence screen")
                .attachment
        } else {
            *next_attachment = next_attachment
                .checked_add(1)
                .ok_or_else(|| io::Error::other("workspace presence attachment IDs exhausted"))?;
            self.connection = Some(identity);
            self.published = None;
            self.interaction = 0;
            *next_attachment
        };
        let collaborators = snapshot
            .entries
            .iter()
            .filter(|entry| entry.connection != snapshot.connection);
        if !same_connection
            || self
                .screen
                .as_ref()
                .is_some_and(|screen| !collaborators.clone().eq(screen.collaborators.iter()))
        {
            self.screen = Some(Arc::new(PresenceScreen {
                attachment,
                device: snapshot.local_device.clone(),
                collaborators: collaborators.cloned().collect(),
            }));
        }
        if let Some(input) = input.filter(|input| {
            input.attachment == attachment && self.published.as_ref() != Some(*input)
        }) {
            client
                .publish_presence(input.view.clone(), input.interaction > self.interaction)
                .map_err(io::Error::other)?;
            self.interaction = self.interaction.max(input.interaction);
            self.published = Some(input.clone());
        }
        Ok(())
    }
}
