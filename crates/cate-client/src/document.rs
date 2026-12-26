mod checkpoint;
mod layout_history;
mod window_layouts;
pub use checkpoint::{DOCUMENT_CHECKPOINT_VERSION, MAX_DOCUMENT_CHECKPOINT_BYTES};
pub use layout_history::{LayoutHistoryDirection, LayoutHistoryState};
pub use window_layouts::WindowDocks;

use cate_model::{
    Batch, BrowserPanelState, BrowserTabOperation, ClientId, Document, EpochId, Operation, PanelId,
};
use cate_protocol::{
    DocumentAck, DocumentCommandError, DocumentEvent, DocumentMutation, DocumentSnapshot,
    DocumentWarning, EditorRevealPosition, OperationKey,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    error::Error,
    fmt,
    io::{self, Write},
    sync::Arc,
};

const MAX_EDITS: usize = 256;
const MAX_JOURNAL_BYTES: usize = 8 * 1024 * 1024;
const MAX_BATCH_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalEditId(u64);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum EditState {
    Queued,
    InFlight,
    Accepted {
        epoch: EpochId,
        sequence: u64,
        exact: bool,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum EditIssue {
    Rejected(DocumentCommandError),
    RebaseConflict(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingEdit {
    pub id: LocalEditId,
    pub key: Option<OperationKey>,
    pub state: EditState,
    pub recovering: bool,
    pub issue: Option<EditIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectionError {
    InvalidSnapshot,
    /// A valid snapshot from a new epoch omits previously durable state.
    DurableHistoryMissing {
        retained_through: u64,
        offered_through: u64,
        quarantined: bool,
    },
    InvalidCheckpoint,
    /// A new epoch retired this client's counter while edits keyed beyond its
    /// durable floor remain; their outcome cannot be proven.
    IdentityRetired {
        uncertain: usize,
    },
    StaleEpoch,
    ResyncRequired,
    InvalidEdit(String),
    LimitExceeded,
    UnknownEdit,
    UnsafeWithdrawal,
    InvalidAcknowledgement,
    PersistenceBlocked,
    NoHistory,
    HistoryPending,
}
impl fmt::Display for ProjectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl Error for ProjectionError {}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    status: PendingEdit,
    batch: Batch,
    #[serde(skip)]
    bytes: usize,
    accepted_once: bool,
    definitively_rejected: bool,
    #[serde(skip)]
    layout_direction: Option<LayoutHistoryDirection>,
    /// Leaves the visible document alone until the runtime accepts it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    held: bool,
    /// A held edit whose connection ended before its answer.
    #[serde(skip)]
    released: bool,
}

/// One projection per stable client identity. Pure state: no UI, native I/O,
/// timers or engine implementation. Only structural document edits are replayed;
/// resource commands must use acknowledged session/resource ports instead.
pub struct DocumentProjection {
    client: ClientId,
    confirmed: DocumentSnapshot,
    editor_reveals: BTreeMap<PanelId, EditorRevealPosition>,
    visible: Document,
    journal: VecDeque<Entry>,
    exact_durable_edits: VecDeque<LocalEditId>,
    browser_open_receipts: VecDeque<(LocalEditId, PanelId, u64)>,
    bytes: usize,
    next_edit: u64,
    durable_hint: u64,
    needs_snapshot: bool,
    layout: Box<layout_history::LayoutHistory>,
    windows: Box<window_layouts::WindowLayouts>,
}

impl DocumentProjection {
    pub fn new(client: ClientId, mut snapshot: DocumentSnapshot) -> Result<Self, ProjectionError> {
        validate_snapshot(&snapshot)?;
        Ok(Self {
            client,
            visible: snapshot.document.clone(),
            durable_hint: snapshot.durable_through,
            editor_reveals: std::mem::take(&mut snapshot.editor_reveals),
            confirmed: snapshot,
            journal: VecDeque::new(),
            exact_durable_edits: VecDeque::new(),
            browser_open_receipts: VecDeque::new(),
            bytes: 0,
            next_edit: 1,
            needs_snapshot: false,
            layout: Box::default(),
            windows: Box::default(),
        })
    }
    pub fn confirmed(&self) -> &DocumentSnapshot {
        &self.confirmed
    }
    pub fn editor_reveals(&self) -> &BTreeMap<PanelId, EditorRevealPosition> {
        &self.editor_reveals
    }
    pub fn visible(&self) -> &Document {
        &self.visible
    }
    /// Draws the document's windows from now on: each gets a layout of this
    /// client's own, from what the device `saved`.
    pub fn arrange_windows(&mut self, saved: WindowDocks) {
        self.windows.arrange(saved);
        self.windows.sync(&self.visible, !self.needs_snapshot);
    }
    /// How this client arranges the windows of the visible document; empty for
    /// a client that draws none.
    pub fn window_docks(&self) -> &Arc<WindowDocks> {
        self.windows.docks()
    }
    /// Does an edit that only concerns this client's window layouts. False when
    /// it is one for the document, to be submitted.
    pub fn edit_window(&mut self, operation: &Operation) -> bool {
        self.windows.edit(&self.visible, operation)
    }
    pub fn needs_snapshot(&self) -> bool {
        self.needs_snapshot
    }
    pub fn pending(&self) -> impl Iterator<Item = &PendingEdit> {
        self.journal.iter().map(|entry| &entry.status)
    }

    /// Whether this projection saw exact acceptance in its current epoch.
    /// Recent durable edits remain observable after their journal entries retire.
    pub fn exact_edit_accepted(&self, id: LocalEditId) -> bool {
        !self.needs_snapshot
            && (self.exact_durable_edits.contains(&id) || self.journal.iter().any(|entry| {
                entry.status.id == id
                    && matches!(&entry.status.state, EditState::Accepted { epoch, exact: true, .. }
                            if epoch == &self.confirmed.epoch)
            }))
    }

    /// Tab allocated by an observed, exact local open in the current epoch.
    pub fn opened_browser_tab(&self, edit: LocalEditId) -> Option<(&PanelId, u64)> {
        if self.needs_snapshot {
            return None;
        }
        self.browser_open_receipts
            .iter()
            .find(|(id, _, _)| *id == edit)
            .map(|(_, panel, tab)| (panel, *tab))
    }

    fn remember_browser_opens(
        &mut self,
        receipts: impl IntoIterator<Item = (LocalEditId, PanelId, u64)>,
    ) {
        for receipt in receipts {
            if self.browser_open_receipts.len() == MAX_EDITS {
                self.browser_open_receipts.pop_front();
            }
            self.browser_open_receipts.push_back(receipt);
        }
    }

    /// Submits an edit that shows only once the runtime accepted it, and that
    /// is not sent again after its connection ended: a close whose answers
    /// hold for the work the runtime reported, not for a later state.
    pub fn submit_held(&mut self, batch: Batch) -> Result<LocalEditId, ProjectionError> {
        let id = self.submit(batch)?;
        self.journal.back_mut().expect("submitted edit").held = true;
        self.rebuild();
        Ok(id)
    }

    /// The connection ended: a held edit without an answer is dropped, unless
    /// the next snapshot shows that the runtime did accept it.
    pub(crate) fn release_held(&mut self) {
        for entry in &mut self.journal {
            entry.released = entry.held && !entry.accepted_once;
        }
        self.drop_released(None);
        self.rebuild();
    }

    /// Drops released edits never sent, and the sent ones beyond `counter`.
    fn drop_released(&mut self, counter: Option<u64>) {
        let bytes = &mut self.bytes;
        self.journal.retain(|entry| {
            let dropped = entry.released
                && match &entry.status.key {
                    None => true,
                    Some(key) => counter.is_some_and(|counter| key.counter > counter),
                };
            if dropped {
                *bytes -= entry.bytes;
            }
            !dropped
        });
    }

    /// A target may name a stack or split of this client's window layouts:
    /// the edit then names the window, and the panel shows there.
    pub fn submit(&mut self, mut batch: Batch) -> Result<LocalEditId, ProjectionError> {
        self.windows.settle(&self.visible, &mut batch);
        let submitted = self.submit_settled(batch);
        if submitted.is_err() {
            self.windows.forget_spots();
        }
        submitted
    }

    fn submit_settled(&mut self, batch: Batch) -> Result<LocalEditId, ProjectionError> {
        if self.needs_snapshot {
            return Err(ProjectionError::ResyncRequired);
        }
        if self.confirmed.persistence_problem.is_some() {
            return Err(ProjectionError::PersistenceBlocked);
        }
        let bytes = batch_bytes(&batch)?;
        if self.journal.len() >= MAX_EDITS || bytes > MAX_JOURNAL_BYTES - self.bytes {
            return Err(ProjectionError::LimitExceeded);
        }
        let next = self
            .next_edit
            .checked_add(1)
            .ok_or(ProjectionError::LimitExceeded)?;
        let mut visible = self.visible.clone();
        visible
            .apply_batch(&batch, |_| Ok(()))
            .map_err(|error| ProjectionError::InvalidEdit(error.to_string()))?;
        let id = LocalEditId(self.next_edit);
        self.next_edit = next;
        self.journal.push_back(Entry {
            status: PendingEdit {
                id,
                key: None,
                state: EditState::Queued,
                recovering: false,
                issue: None,
            },
            batch,
            bytes,
            accepted_once: false,
            definitively_rejected: false,
            layout_direction: None,
            held: false,
            released: false,
        });
        self.bytes += bytes;
        self.visible = visible;
        self.windows.sync(&self.visible, true);
        Ok(id)
    }

    /// Allocate a server counter only when sending. Unsent local edits retain
    /// their own stable local IDs and can be withdrawn without creating gaps.
    pub fn next_request(&mut self) -> Result<Option<DocumentMutation>, ProjectionError> {
        if self.needs_snapshot {
            return Err(ProjectionError::ResyncRequired);
        }
        if self.confirmed.persistence_problem.is_some() {
            return Err(ProjectionError::PersistenceBlocked);
        }
        if self
            .journal
            .iter()
            .any(|entry| entry.status.state == EditState::InFlight)
        {
            return Ok(None);
        }
        let counter = self
            .confirmed
            .client_counters
            .get(&self.client)
            .copied()
            .unwrap_or(0);
        for entry in &mut self.journal {
            if let Some(key) = &entry.status.key
                && key.counter <= counter
            {
                continue;
            }
            // Acknowledgements may precede their ordered change. Wait for that
            // change rather than assigning a later operation the same counter.
            if matches!(entry.status.state, EditState::Accepted { .. }) {
                return Ok(None);
            }
            if entry.status.issue.is_some() {
                return Ok(None);
            }
            let expected = counter
                .checked_add(1)
                .ok_or(ProjectionError::LimitExceeded)?;
            let key = entry.status.key.get_or_insert_with(|| OperationKey {
                client: self.client.clone(),
                counter: expected,
            });
            if key.counter != expected {
                return Ok(None);
            }
            entry.status.state = EditState::InFlight;
            return Ok(Some(DocumentMutation {
                epoch: self.confirmed.epoch.clone(),
                base_sequence: self.confirmed.sequence,
                key: key.clone(),
                batch: entry.batch.clone(),
            }));
        }
        Ok(None)
    }

    pub fn acknowledge(
        &mut self,
        key: &OperationKey,
        ack: DocumentAck,
    ) -> Result<(), ProjectionError> {
        if ack.epoch != self.confirmed.epoch {
            return Err(ProjectionError::StaleEpoch);
        }
        if key.client != self.client || key.counter == 0 || ack.sequence < key.counter {
            return Err(ProjectionError::InvalidAcknowledgement);
        }
        let Some(entry) = self
            .journal
            .iter_mut()
            .find(|entry| entry.status.key.as_ref() == Some(key))
        else {
            if key.counter
                <= self
                    .confirmed
                    .client_counters
                    .get(&self.client)
                    .copied()
                    .unwrap_or(0)
                && ack.sequence <= self.confirmed.durable_through
            {
                return Ok(());
            }
            return Err(ProjectionError::UnknownEdit);
        };
        if let EditState::Accepted {
            epoch,
            sequence,
            exact,
        } = &entry.status.state
            && epoch == &ack.epoch
            && (if *exact {
                *sequence != ack.sequence
            } else {
                ack.sequence > *sequence
            })
        {
            return Err(ProjectionError::InvalidAcknowledgement);
        }
        entry.status.state = EditState::Accepted {
            epoch: ack.epoch,
            sequence: ack.sequence,
            exact: true,
        };
        entry.accepted_once = true;
        entry.status.issue = None;
        entry.definitively_rejected = false;
        self.durable_hint = self.durable_hint.max(ack.durable_through);
        self.rebuild();
        Ok(())
    }

    pub fn reject(
        &mut self,
        key: &OperationKey,
        error: DocumentCommandError,
    ) -> Result<(), ProjectionError> {
        let index = self
            .journal
            .iter()
            .position(|entry| entry.status.key.as_ref() == Some(key))
            .ok_or(ProjectionError::UnknownEdit)?;
        let entry = &mut self.journal[index];
        if entry.accepted_once && matches!(entry.status.state, EditState::Accepted { .. }) {
            return Ok(());
        }
        if error == DocumentCommandError::TerminalCloseExpired
            && !entry.accepted_once
            && matches!(
                entry.batch.operations.as_slice(),
                [cate_model::Operation::CompareTerminalClosure { .. }]
            )
        {
            // A replacement runtime can reject the same exact inverse after
            // snapshot recovery has cleared the old layout stacks.
            self.layout
                .expire(entry.layout_direction, &entry.batch, entry.status.id);
            self.bytes -= self.journal.remove(index).expect("located edit").bytes;
            self.rebuild();
            return Ok(());
        }
        entry.status.state = EditState::Queued;
        match error {
            DocumentCommandError::InvalidBatch(_)
            | DocumentCommandError::Gone(_)
            | DocumentCommandError::DuplicateConflict
            | DocumentCommandError::TerminalCloseExpired => {
                entry.definitively_rejected = true;
                entry.status.issue = Some(EditIssue::Rejected(error));
            }
            _ => {
                self.needs_snapshot = true;
            }
        }
        self.rebuild();
        Ok(())
    }

    /// Uncertain in-flight requests and once-accepted recovery edits cannot be
    /// discarded as if they never happened. Retain them until resolved/durable.
    pub fn withdraw(&mut self, id: LocalEditId) -> Result<(), ProjectionError> {
        let index = self
            .journal
            .iter()
            .position(|entry| entry.status.id == id)
            .ok_or(ProjectionError::UnknownEdit)?;
        let entry = &self.journal[index];
        if entry.accepted_once
            || entry.status.state == EditState::InFlight
            || (entry.status.key.is_some() && !entry.definitively_rejected)
        {
            return Err(ProjectionError::UnsafeWithdrawal);
        }
        let removed = self.journal.remove(index).expect("located edit");
        self.bytes -= removed.bytes;
        self.rebuild();
        Ok(())
    }

    /// Validate a complete catch-up candidate before changing journal or state.
    pub fn install_changes(
        &mut self,
        changes: cate_protocol::DocumentChanges,
    ) -> Result<(), ProjectionError> {
        use cate_protocol::document_rpc::{
            MAX_DOCUMENT_HISTORY_BYTES, MAX_DOCUMENT_HISTORY_CHANGES,
        };
        if changes.epoch != self.confirmed.epoch
            || changes.after != self.confirmed.sequence
            || changes.changes.len() > MAX_DOCUMENT_HISTORY_CHANGES
            || changes.sequence.checked_sub(changes.after) != Some(changes.changes.len() as u64)
        {
            return Err(ProjectionError::InvalidSnapshot);
        }
        let mut budget = Counter {
            remaining: MAX_DOCUMENT_HISTORY_BYTES,
        };
        let mut candidate = self.confirmed.clone();
        let mut layout = self.layout.clone();
        let mut browser_opens = Vec::new();
        for event in changes.changes {
            serde_json::to_writer(&mut budget, &event)
                .map_err(|_| ProjectionError::InvalidSnapshot)?;
            let DocumentEvent::Applied {
                epoch,
                sequence,
                key,
                batch,
            } = event
            else {
                return Err(ProjectionError::InvalidSnapshot);
            };
            if epoch != candidate.epoch
                || candidate.sequence.checked_add(1) != Some(sequence)
                || candidate
                    .client_counters
                    .get(&key.client)
                    .copied()
                    .unwrap_or(0)
                    .checked_add(1)
                    != Some(key.counter)
            {
                return Err(ProjectionError::InvalidSnapshot);
            }
            batch_bytes(&batch).map_err(|_| ProjectionError::InvalidSnapshot)?;
            let own = (key.client == self.client).then(|| {
                self.journal
                    .iter()
                    .find(|entry| entry.status.key.as_ref() == Some(&key) && entry.batch == batch)
            });
            let before = matches!(own, Some(Some(_))).then(|| candidate.document.clone());
            candidate
                .document
                .apply_batch(&batch, |_| Ok(()))
                .map_err(|_| ProjectionError::InvalidSnapshot)?;
            match (own, before) {
                (Some(Some(entry)), Some(before)) => {
                    layout.record(
                        &before,
                        &candidate.document,
                        &batch,
                        entry.layout_direction,
                        &epoch,
                        sequence,
                    );
                    browser_opens.extend(browser_open_receipt(
                        entry.status.id,
                        &batch,
                        &candidate.document,
                    ));
                }
                (Some(None), _) => layout.clear(),
                _ => {}
            }
            candidate.sequence = sequence;
            candidate.client_counters.insert(key.client, key.counter);
        }
        candidate.durable_through = changes.durable_through;
        candidate.warnings = changes.warnings;
        candidate.persistence_problem = changes.persistence_problem;
        candidate.editor_reveals = changes.editor_reveals;
        self.install_snapshot_with_history(candidate, Some(layout))?;
        self.remember_browser_opens(browser_opens);
        Ok(())
    }

    pub fn install_snapshot(&mut self, snapshot: DocumentSnapshot) -> Result<(), ProjectionError> {
        self.install_snapshot_with_history(snapshot, None)
    }

    fn install_snapshot_with_history(
        &mut self,
        mut snapshot: DocumentSnapshot,
        layout: Option<Box<layout_history::LayoutHistory>>,
    ) -> Result<(), ProjectionError> {
        validate_snapshot(&snapshot)?;
        let same_epoch = snapshot.epoch == self.confirmed.epoch;
        // A new epoch may lose acknowledged-but-not-durable edits, never an
        // observed durable frontier. Even without per-operation history, each
        // client's counter has a safe floor after subtracting the entire tail.
        let nondurable_tail = self.confirmed.sequence.saturating_sub(self.durable_hint);
        let floor = |counter: &u64| counter.saturating_sub(nondurable_tail);
        // Only a new epoch can retire counters. The floors of counters it no
        // longer lists must fit, in total, within the growth of the retired sum.
        let retired = |(client, _): &(&ClientId, &u64)| {
            !same_epoch && !snapshot.client_counters.contains_key(*client)
        };
        let retired_floors = self
            .confirmed
            .client_counters
            .iter()
            .filter(retired)
            .try_fold(0u64, |sum, (_, counter)| sum.checked_add(floor(counter)));
        if snapshot.durable_through < self.durable_hint
            || snapshot.retired_counters < self.confirmed.retired_counters
            || retired_floors.is_none_or(|floors| {
                floors > snapshot.retired_counters - self.confirmed.retired_counters
            })
            || self
                .confirmed
                .client_counters
                .iter()
                .filter(|entry| !retired(entry))
                .any(|(client, counter)| {
                    snapshot.client_counters.get(client).copied().unwrap_or(0) < floor(counter)
                })
        {
            if same_epoch {
                return Err(ProjectionError::InvalidSnapshot);
            }
            self.needs_snapshot = true;
            return Err(ProjectionError::DurableHistoryMissing {
                retained_through: self.durable_hint,
                offered_through: snapshot.durable_through,
                quarantined: snapshot
                    .warnings
                    .contains(&DocumentWarning::QuarantinedState),
            });
        }
        if same_epoch
            && (snapshot.sequence < self.confirmed.sequence
                || self
                    .confirmed
                    .client_counters
                    .iter()
                    .any(|(client, counter)| {
                        snapshot.client_counters.get(client).copied().unwrap_or(0) < *counter
                    }))
        {
            return Err(ProjectionError::InvalidSnapshot);
        }
        let previous_counter = self
            .confirmed
            .client_counters
            .get(&self.client)
            .copied()
            .unwrap_or(0);
        // When this client's own counter was retired, edits keyed within its
        // floor are included; a later keyed edit has an unknowable outcome.
        // Without growth of the retired sum, a missing counter is a rollback
        // of non-durable edits, which replay with their original keys.
        let own_retired = !same_epoch
            && previous_counter != 0
            && snapshot.retired_counters > self.confirmed.retired_counters
            && !snapshot.client_counters.contains_key(&self.client);
        let counter = if own_retired {
            floor(&previous_counter)
        } else {
            snapshot
                .client_counters
                .get(&self.client)
                .copied()
                .unwrap_or(0)
        };
        if own_retired {
            let uncertain = self
                .journal
                .iter()
                .filter(|entry| {
                    entry
                        .status
                        .key
                        .as_ref()
                        .is_some_and(|key| key.counter > counter)
                })
                .count();
            if uncertain != 0 {
                self.needs_snapshot = true;
                return Err(ProjectionError::IdentityRetired { uncertain });
            }
        }
        if self.journal.iter().any(|entry| entry.status.key.as_ref().is_some_and(|key| key.counter <= counter)
            && matches!(&entry.status.state, EditState::Accepted { epoch, sequence, exact: true } if epoch == &snapshot.epoch && *sequence > snapshot.sequence)) {
            return Err(ProjectionError::InvalidSnapshot);
        }
        self.drop_released(Some(counter));
        for entry in &mut self.journal {
            // A counter alone cannot prove that a definitively rejected batch
            // was included: DuplicateConflict can refer to different content.
            if entry.definitively_rejected {
                continue;
            }
            if let Some(key) = &entry.status.key {
                if key.counter <= counter {
                    let (sequence, exact) = match &entry.status.state {
                        EditState::Accepted {
                            epoch,
                            sequence,
                            exact: true,
                        } if epoch == &snapshot.epoch && *sequence <= snapshot.sequence => {
                            (*sequence, true)
                        }
                        _ => (snapshot.sequence, false), // Conservative upper bound until receipt/durable.
                    };
                    entry.status.state = EditState::Accepted {
                        epoch: snapshot.epoch.clone(),
                        sequence,
                        exact,
                    };
                    entry.accepted_once = true;
                    entry.status.recovering = false;
                    entry.status.issue = None;
                } else {
                    entry.status.state = EditState::Queued;
                    entry.status.recovering = entry.accepted_once;
                }
            }
        }
        self.durable_hint = if same_epoch {
            self.durable_hint.max(snapshot.durable_through)
        } else {
            snapshot.durable_through
        };
        if let Some(layout) = layout {
            self.layout = layout;
            for entry in &mut self.journal {
                if entry
                    .status
                    .key
                    .as_ref()
                    .is_some_and(|key| key.counter <= counter)
                {
                    entry.layout_direction = None;
                }
            }
        } else if !same_epoch || counter != previous_counter {
            self.layout.clear();
            for entry in &mut self.journal {
                entry.layout_direction = None;
            }
        }
        if !same_epoch {
            self.exact_durable_edits.clear();
            self.browser_open_receipts.clear();
        }
        self.editor_reveals = std::mem::take(&mut snapshot.editor_reveals);
        self.confirmed = snapshot;
        self.needs_snapshot = false;
        self.rebuild();
        Ok(())
    }

    pub fn apply_event(&mut self, event: DocumentEvent) -> Result<(), ProjectionError> {
        if self.needs_snapshot {
            return Err(ProjectionError::ResyncRequired);
        }
        match event {
            DocumentEvent::Applied {
                epoch,
                sequence,
                key,
                batch,
            } => {
                if epoch != self.confirmed.epoch {
                    return Err(ProjectionError::StaleEpoch);
                }
                if sequence != 0
                    && sequence <= self.confirmed.sequence
                    && key.counter != 0
                    && key.counter
                        <= self
                            .confirmed
                            .client_counters
                            .get(&key.client)
                            .copied()
                            .unwrap_or(0)
                {
                    return Ok(());
                }
                let expected = self
                    .confirmed
                    .client_counters
                    .get(&key.client)
                    .copied()
                    .unwrap_or(0)
                    .checked_add(1);
                if self.confirmed.sequence.checked_add(1) != Some(sequence)
                    || expected != Some(key.counter)
                {
                    self.needs_snapshot = true;
                    return Err(ProjectionError::ResyncRequired);
                }
                let own = if key.client == self.client {
                    Some(
                        self.journal
                            .iter()
                            .position(|entry| {
                                entry.status.key.as_ref() == Some(&key) && entry.batch == batch
                            })
                            .ok_or_else(|| {
                                self.needs_snapshot = true;
                                ProjectionError::ResyncRequired
                            })?,
                    )
                } else {
                    None
                };
                let mut document = self.confirmed.document.clone();
                if let Some(index) = own
                    && matches!(&self.journal[index].status.state, EditState::Accepted { epoch: accepted_epoch, sequence: accepted_sequence, exact: true } if accepted_epoch == &epoch && *accepted_sequence != sequence)
                {
                    self.needs_snapshot = true;
                    return Err(ProjectionError::ResyncRequired);
                }
                if document.apply_batch(&batch, |_| Ok(())).is_err() {
                    self.needs_snapshot = true;
                    return Err(ProjectionError::ResyncRequired);
                }
                if let Some(index) = own {
                    let opened =
                        browser_open_receipt(self.journal[index].status.id, &batch, &document);
                    self.remember_browser_opens(opened);
                    let entry = &mut self.journal[index];
                    self.layout.record(
                        &self.confirmed.document,
                        &document,
                        &batch,
                        entry.layout_direction.take(),
                        &epoch,
                        sequence,
                    );
                    entry.accepted_once = true;
                    entry.definitively_rejected = false;
                    entry.status.issue = None;
                    entry.status.state = EditState::Accepted {
                        epoch,
                        sequence,
                        exact: true,
                    };
                    entry.status.recovering = false;
                }
                self.editor_reveals.retain(|panel, _| {
                    self.confirmed
                        .document
                        .panels
                        .get(panel)
                        .zip(document.panels.get(panel))
                        .is_some_and(|(before, after)| {
                            before.worktree == after.worktree
                                && before.kind == after.kind
                                && before.fields.get("filePath") == after.fields.get("filePath")
                        })
                });
                self.confirmed.document = document;
                self.confirmed.sequence = sequence;
                self.confirmed
                    .client_counters
                    .insert(key.client, key.counter);
            }
            DocumentEvent::Durable { epoch, through } => {
                if epoch != self.confirmed.epoch {
                    return Err(ProjectionError::StaleEpoch);
                }
                if through > self.confirmed.sequence {
                    self.needs_snapshot = true;
                    return Err(ProjectionError::ResyncRequired);
                }
                self.durable_hint = self.durable_hint.max(through);
                // The runtime reports durability only after a successful write,
                // so it also ends an earlier persistence block.
                self.confirmed.persistence_problem = None;
            }
            DocumentEvent::PersistenceBlocked { epoch, problem } => {
                if epoch != self.confirmed.epoch {
                    return Err(ProjectionError::StaleEpoch);
                }
                self.confirmed.persistence_problem = Some(problem);
            }
            DocumentEvent::EditorReveal { epoch, reveal } => {
                if epoch != self.confirmed.epoch {
                    return Err(ProjectionError::StaleEpoch);
                }
                let position = reveal.position();
                if position.valid()
                    && self
                        .confirmed
                        .document
                        .panels
                        .get(&reveal.panel)
                        .and_then(|panel| panel.editor_file_path())
                        .as_ref()
                        == Some(&reveal.path)
                    && self
                        .editor_reveals
                        .get(&reveal.panel)
                        .is_none_or(|current| current.seq < position.seq)
                {
                    self.editor_reveals.insert(reveal.panel, position);
                }
                return Ok(());
            }
        }
        self.rebuild();
        Ok(())
    }

    fn rebuild(&mut self) {
        let counter = self
            .confirmed
            .client_counters
            .get(&self.client)
            .copied()
            .unwrap_or(0);
        self.confirmed.durable_through = self.durable_hint.min(self.confirmed.sequence);
        self.journal.retain(|entry| {
            let durable = !entry.definitively_rejected && entry.status.key.as_ref().is_some_and(|key| key.counter <= counter)
                && matches!(&entry.status.state, EditState::Accepted { epoch, sequence, .. } if epoch == &self.confirmed.epoch && *sequence <= self.durable_hint);
            if durable {
                self.bytes -= entry.bytes;
                if !self.needs_snapshot && matches!(entry.status.state, EditState::Accepted { exact: true, .. }) {
                    if self.exact_durable_edits.len() == MAX_EDITS {
                        self.exact_durable_edits.pop_front();
                    }
                    self.exact_durable_edits.push_back(entry.status.id);
                }
            }
            !durable
        });
        let mut visible = self.confirmed.document.clone();
        let mut expected = counter.checked_add(1);
        for entry in &mut self.journal {
            if entry
                .status
                .key
                .as_ref()
                .is_some_and(|key| key.counter <= counter)
            {
                continue;
            }
            if entry.definitively_rejected {
                continue;
            }
            entry.status.issue = None;
            if entry
                .status
                .key
                .as_ref()
                .is_some_and(|key| Some(key.counter) != expected)
            {
                entry.status.issue = Some(EditIssue::RebaseConflict(
                    "the computer is missing earlier client operation history".into(),
                ));
                continue;
            }
            let shown = entry.held.then(|| visible.clone());
            if let Err(error) = visible.apply_batch(&entry.batch, |_| Ok(())) {
                entry.status.issue = Some(EditIssue::RebaseConflict(error.to_string()));
            }
            if let Some(shown) = shown {
                visible = shown;
            }
            expected = expected.and_then(|counter| counter.checked_add(1));
        }
        self.visible = visible;
        self.windows.sync(&self.visible, !self.needs_snapshot);
    }
}

fn browser_open_receipt(
    edit: LocalEditId,
    batch: &Batch,
    document: &Document,
) -> Option<(LocalEditId, PanelId, u64)> {
    let [
        Operation::EditBrowser {
            id,
            operation: BrowserTabOperation::Open { .. },
        },
    ] = batch.operations.as_slice()
    else {
        return None;
    };
    let state = BrowserPanelState::from_panel(document.panels.get(id)?).ok()?;
    Some((edit, id.clone(), state.active_tab))
}

fn validate_snapshot(snapshot: &DocumentSnapshot) -> Result<(), ProjectionError> {
    if snapshot.document.validate().is_err()
        || snapshot.durable_through > snapshot.sequence
        || snapshot.client_counters.len() > 128
        || snapshot.editor_reveals.iter().any(|(id, position)| {
            !position.valid()
                || snapshot
                    .document
                    .panels
                    .get(id)
                    .and_then(|panel| panel.editor_file_path())
                    .is_none()
        })
        || snapshot
            .client_counters
            .values()
            .any(|counter| *counter == 0)
        || snapshot
            .client_counters
            .values()
            .try_fold(snapshot.retired_counters, |sum, counter| {
                sum.checked_add(*counter)
            })
            != Some(snapshot.sequence)
    {
        return Err(ProjectionError::InvalidSnapshot);
    }
    Ok(())
}
struct Counter {
    remaining: usize,
}
impl Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "batch size limit",
            ));
        }
        self.remaining -= bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn batch_bytes(batch: &Batch) -> Result<usize, ProjectionError> {
    let mut writer = Counter {
        remaining: MAX_BATCH_BYTES,
    };
    serde_json::to_writer(&mut writer, batch).map_err(|_| ProjectionError::LimitExceeded)?;
    Ok(MAX_BATCH_BYTES - writer.remaining)
}
