//! A client's optimistic view of one workspace's shared settings.
//!
//! Local edits show at once and stay on top of the runtime's values until the
//! runtime answers. A competing remote change to the same key does not
//! replace a pending edit. A refused edit falls back to the runtime's value.
//! The runtime publishes a change before it answers the edit, so a confirmed
//! edit already holds when it settles. A skipped revision asks the caller to
//! subscribe again; confirmed values stay until the fresh snapshot arrives.

use cate_model::settings::SettingsTable;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// One event of the runtime's settings subscription.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkspaceSettingsEvent {
    Snapshot {
        revision: u64,
        values: Map<String, Value>,
    },
    /// The keys that moved at `revision`.
    Change {
        revision: u64,
        patch: Map<String, Value>,
    },
}

/// What applying an event did to the shown values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceSettingsUpdate {
    Changed,
    Unchanged,
    /// A revision was skipped: subscribe again for a fresh snapshot.
    Resubscribe,
}

/// A local edit to send to the runtime and settle with its answer.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceSettingEdit {
    pub key: String,
    pub value: Value,
    sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidWorkspaceSetting(pub String);

struct Confirmed {
    revision: u64,
    values: Map<String, Value>,
}

pub struct WorkspaceSettings {
    table: SettingsTable,
    confirmed: Option<Confirmed>,
    awaiting_snapshot: bool,
    pending: BTreeMap<String, (u64, Value)>,
    next_sequence: u64,
}

impl WorkspaceSettings {
    pub fn new(table: SettingsTable) -> Self {
        Self {
            table,
            confirmed: None,
            awaiting_snapshot: true,
            pending: BTreeMap::new(),
            next_sequence: 0,
        }
    }

    /// Whether the first snapshot arrived.
    pub fn is_ready(&self) -> bool {
        self.confirmed.is_some()
    }

    /// Runtime values with pending local edits on top; defaults before the
    /// first snapshot.
    pub fn values(&self) -> Map<String, Value> {
        let mut values = self.confirmed.as_ref().map_or_else(
            || self.table.defaults(),
            |confirmed| confirmed.values.clone(),
        );
        for (key, (_, value)) in &self.pending {
            values.insert(key.clone(), value.clone());
        }
        values
    }

    pub fn get(&self, key: &str) -> Option<Value> {
        self.values().remove(key)
    }

    /// Show `value` at once. The returned edit goes to the runtime.
    pub fn edit(
        &mut self,
        key: &str,
        value: Value,
    ) -> Result<WorkspaceSettingEdit, InvalidWorkspaceSetting> {
        if !self.table.validate(key, &value) {
            return Err(InvalidWorkspaceSetting(key.to_owned()));
        }
        self.next_sequence += 1;
        self.pending
            .insert(key.to_owned(), (self.next_sequence, value.clone()));
        Ok(WorkspaceSettingEdit {
            key: key.to_owned(),
            value,
            sequence: self.next_sequence,
        })
    }

    /// The runtime answered `edit`, accepted or refused. Returns whether the
    /// shown values changed. A later edit of the same key stays pending.
    pub fn settle(&mut self, edit: &WorkspaceSettingEdit) -> bool {
        if self
            .pending
            .get(&edit.key)
            .is_none_or(|(sequence, _)| *sequence != edit.sequence)
        {
            return false;
        }
        let before = self.get(&edit.key);
        self.pending.remove(&edit.key);
        self.get(&edit.key) != before
    }

    pub fn apply(&mut self, event: WorkspaceSettingsEvent) -> WorkspaceSettingsUpdate {
        let before = self.values();
        match event {
            WorkspaceSettingsEvent::Snapshot { revision, values } => {
                self.awaiting_snapshot = false;
                self.confirmed = Some(Confirmed {
                    revision,
                    values: self.table.normalize(&Value::Object(values)),
                });
            }
            WorkspaceSettingsEvent::Change { revision, patch } => {
                if self.awaiting_snapshot {
                    return WorkspaceSettingsUpdate::Unchanged;
                }
                let Some(confirmed) = self
                    .confirmed
                    .as_mut()
                    .filter(|confirmed| confirmed.revision.checked_add(1) == Some(revision))
                else {
                    self.awaiting_snapshot = true;
                    return WorkspaceSettingsUpdate::Resubscribe;
                };
                confirmed.revision = revision;
                for (key, value) in patch {
                    if self.table.validate(&key, &value) {
                        confirmed.values.insert(key, value);
                    }
                }
            }
        }
        if self.values() == before {
            WorkspaceSettingsUpdate::Unchanged
        } else {
            WorkspaceSettingsUpdate::Changed
        }
    }
}
