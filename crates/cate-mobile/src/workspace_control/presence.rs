use cate_client::{PresenceAttachment, PresenceConnection, PresenceView};
use cate_model::{EpochId, PanelId};
use cate_protocol::{
    Message,
    presence_rpc::{Attention, PresenceEntry},
};
use std::io;

pub(super) struct MobilePresence {
    connection: PresenceConnection,
    attachment: PresenceAttachment,
    epoch: EpochId,
    pub(super) foreground: bool,
    pub(super) terminal_focused: bool,
}

impl MobilePresence {
    pub(super) fn new(epoch: EpochId) -> io::Result<Self> {
        let mut connection = PresenceConnection::default();
        let attachment = connection.attach().map_err(io::Error::other)?;
        Ok(Self {
            connection,
            attachment,
            epoch,
            foreground: false,
            terminal_focused: false,
        })
    }

    pub(super) fn publish(&mut self, panel: Option<PanelId>, interacted: bool) {
        let panel = panel.filter(|_| self.foreground);
        let focused = panel.clone().filter(|_| self.terminal_focused);
        let view = PresenceView {
            viewed: panel.into_iter().collect(),
            focused,
            attention: if self.foreground {
                Attention::Active
            } else {
                Attention::Away
            },
        };
        // This view can contain only the one current terminal.
        let _ = self.connection.publish(view, interacted && self.foreground);
    }

    pub(super) fn collaborators(&self) -> impl Iterator<Item = &PresenceEntry> {
        self.connection
            .projection()
            .snapshot()
            .into_iter()
            .flat_map(|snapshot| {
                snapshot
                    .entries
                    .iter()
                    .filter(move |entry| entry.device != snapshot.local_device)
            })
    }

    pub(super) fn take_requests(&mut self) -> impl Iterator<Item = Message> + use<> {
        self.connection
            .take_requests()
            .unwrap_or_default()
            .into_iter()
            .map(|outbound| outbound.message)
    }

    pub(super) fn receive(&mut self, message: Message) {
        // A damaged presence feed clears this projection without stopping the
        // control connection's document and terminal work.
        let _ = self.connection.receive(self.attachment, message);
        if self
            .connection
            .projection()
            .cursor()
            .is_some_and(|cursor| cursor.epoch != self.epoch)
        {
            self.connection.connection_lost(self.attachment);
        }
    }

    pub(super) fn expire(&mut self, id: u64) {
        self.connection.request_expired(self.attachment, id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::{
        RpcMethod,
        presence_rpc::{self as rpc, PresenceCursor, PresenceSnapshot},
    };

    #[test]
    fn publishes_actual_foreground_terminal_focus_and_clears_it_when_away() {
        fn response<M: RpcMethod>(id: u64, output: &M::Output) -> Message {
            Message::Response {
                id,
                reply: M::reply(output).unwrap(),
            }
        }
        fn update(presence: &mut MobilePresence) -> (u64, rpc::PresenceReport) {
            presence
                .take_requests()
                .find_map(|message| match message {
                    Message::Request { id, method, params } if method == rpc::UPDATE => {
                        Some((id, rpc::Update::decode_params(params).unwrap()))
                    }
                    _ => None,
                })
                .unwrap()
        }

        let epoch = EpochId::new("mobile-presence").unwrap();
        let panel = PanelId::new("mobile-terminal").unwrap();
        let mut presence = MobilePresence::new(epoch.clone()).unwrap();
        presence.foreground = true;
        presence.terminal_focused = true;
        presence.publish(Some(panel.clone()), true);
        let mut requests = presence.take_requests();
        let Some(Message::Request { id, method, .. }) = requests.next() else {
            panic!("presence must poll before its first publication");
        };
        assert_eq!(method, rpc::POLL);
        assert!(requests.next().is_none());
        presence.receive(response::<rpc::Poll>(
            id,
            &PresenceSnapshot {
                cursor: PresenceCursor {
                    epoch: epoch.clone(),
                    revision: 0,
                },
                connection: 1,
                local_device: "1".repeat(64),
                observed_at_ms: 0,
                entries: Vec::new(),
            },
        ));
        let (id, foreground) = update(&mut presence);
        assert_eq!(foreground.focused.as_ref(), Some(&panel));
        assert_eq!(foreground.viewed.iter().collect::<Vec<_>>(), vec![&panel]);
        assert_eq!(foreground.attention, Attention::Active);
        assert!(foreground.active);
        presence.receive(response::<rpc::Update>(
            id,
            &PresenceCursor { epoch, revision: 1 },
        ));
        presence.foreground = false;
        presence.publish(Some(panel), true);
        let (_, away) = update(&mut presence);
        assert!(away.focused.is_none() && away.viewed.is_empty());
        assert_eq!(away.attention, Attention::Away);
        assert!(!away.active);
    }
}
