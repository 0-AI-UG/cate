use cate_protocol::presence_rpc::{
    MAX_CONNECTIONS, MAX_VIEWED_PANELS, PresenceCursor, PresenceSnapshot,
};
use std::{collections::BTreeSet, error::Error, fmt};

fn valid_device(device: &str) -> bool {
    device.len() == 64
        && device
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresenceAttachment(u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceProjectionError {
    InvalidSnapshot,
    IdExhausted,
}
impl fmt::Display for PresenceProjectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl Error for PresenceProjectionError {}
/// Ephemeral online state. Native adapters supply attachment identity and elapsed
/// time; this core owns no clock, transport, native state or recovery journal.
#[derive(Default)]
pub struct PresenceProjection {
    generation: u64,
    attached: bool,
    snapshot: Option<PresenceSnapshot>,
}
impl PresenceProjection {
    pub fn attach(&mut self) -> Result<PresenceAttachment, PresenceProjectionError> {
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(PresenceProjectionError::IdExhausted)?;
        self.attached = true;
        self.snapshot = None;
        Ok(PresenceAttachment(self.generation))
    }
    pub fn disconnect(&mut self, attachment: PresenceAttachment) {
        if self.attached && attachment.0 == self.generation {
            self.attached = false;
            self.snapshot = None;
        }
    }
    pub fn snapshot(&self) -> Option<&PresenceSnapshot> {
        self.snapshot.as_ref()
    }
    pub fn cursor(&self) -> Option<&PresenceCursor> {
        self.snapshot.as_ref().map(|snapshot| &snapshot.cursor)
    }
    pub fn install(
        &mut self,
        attachment: PresenceAttachment,
        snapshot: PresenceSnapshot,
    ) -> Result<bool, PresenceProjectionError> {
        if !self.attached || attachment.0 != self.generation {
            return Ok(false);
        }
        let mut ids = BTreeSet::new();
        let valid = (snapshot.cursor.revision != 0 || snapshot.entries.is_empty())
            && snapshot.connection != 0
            && valid_device(&snapshot.local_device)
            && snapshot.entries.len() <= MAX_CONNECTIONS
            && snapshot.entries.iter().all(|entry| {
                entry.connection != 0
                    && ids.insert(entry.connection)
                    && valid_device(&entry.device)
                    && (entry.connection != snapshot.connection
                        || entry.device == snapshot.local_device)
                    && !entry.name.is_empty()
                    && entry.name.len() <= 128
                    && !entry.name.chars().any(char::is_control)
                    && entry.viewed.len() <= MAX_VIEWED_PANELS
                    && entry
                        .focused
                        .as_ref()
                        .is_none_or(|id| entry.viewed.contains(id))
                    && entry
                        .last_activity_ms
                        .is_none_or(|at| at <= snapshot.observed_at_ms)
            });
        if !valid {
            return Err(PresenceProjectionError::InvalidSnapshot);
        }
        if let Some(previous) = &self.snapshot {
            if previous.cursor.epoch != snapshot.cursor.epoch
                || previous.connection != snapshot.connection
                || previous.local_device != snapshot.local_device
                || previous.cursor.revision > snapshot.cursor.revision
                || previous.observed_at_ms > snapshot.observed_at_ms
                || previous.cursor.revision == snapshot.cursor.revision
                    && previous.entries != snapshot.entries
            {
                return Err(PresenceProjectionError::InvalidSnapshot);
            }
            for entry in &snapshot.entries {
                if let Some(old) = previous
                    .entries
                    .iter()
                    .find(|old| old.connection == entry.connection)
                    && (old.device != entry.device
                        || old.name != entry.name
                        || old.features != entry.features
                        || old
                            .last_activity_ms
                            .is_some_and(|at| entry.last_activity_ms.is_none_or(|next| next < at)))
                {
                    return Err(PresenceProjectionError::InvalidSnapshot);
                }
            }
        }
        self.snapshot = Some(snapshot);
        Ok(true)
    }
    /// Age at the server observation plus an adapter-supplied elapsed duration.
    pub fn activity_age_ms(&self, connection: u64, elapsed_ms: u64) -> Option<u64> {
        let snapshot = self.snapshot.as_ref()?;
        let activity = snapshot
            .entries
            .iter()
            .find(|entry| entry.connection == connection)?
            .last_activity_ms?;
        Some(
            snapshot
                .observed_at_ms
                .saturating_sub(activity)
                .saturating_add(elapsed_ms),
        )
    }
}
