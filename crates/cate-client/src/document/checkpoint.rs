use super::*;

// Snapshot (at most the document bulk bound), batches (8 MiB), and metadata.
pub const MAX_DOCUMENT_CHECKPOINT_BYTES: usize = 32 * 1024 * 1024;
/// The form of a checkpoint; it holds the document, so it changes with it.
pub const DOCUMENT_CHECKPOINT_VERSION: u32 = 2;

#[derive(Serialize)]
struct CheckpointRef<'a> {
    version: u32,
    scope: &'a str,
    client: &'a ClientId,
    confirmed: &'a DocumentSnapshot,
    journal: &'a VecDeque<Entry>,
    next_edit: u64,
    durable_hint: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    version: u32,
    scope: String,
    client: ClientId,
    confirmed: DocumentSnapshot,
    #[serde(deserialize_with = "read_journal")]
    journal: VecDeque<Entry>,
    next_edit: u64,
    durable_hint: u64,
}

impl DocumentProjection {
    /// Encode recovery state for a caller-selected workspace identity. This is
    /// not a persistence acknowledgement: the shell must durably publish it.
    /// Before sending a mutation, persist a checkpoint taken after key allocation
    /// so a process crash cannot replay that intent with a different operation key.
    pub fn checkpoint(&self, scope: &str) -> Result<Vec<u8>, ProjectionError> {
        if !valid_scope(scope) {
            return Err(ProjectionError::InvalidCheckpoint);
        }
        let value = CheckpointRef {
            version: DOCUMENT_CHECKPOINT_VERSION,
            scope,
            client: &self.client,
            confirmed: &self.confirmed,
            journal: &self.journal,
            next_edit: self.next_edit,
            durable_hint: self.durable_hint,
        };
        // Preflight without allocating an unbounded output buffer.
        serde_json::to_writer(
            Counter {
                remaining: MAX_DOCUMENT_CHECKPOINT_BYTES,
            },
            &value,
        )
        .map_err(|_| ProjectionError::LimitExceeded)?;
        serde_json::to_vec(&value).map_err(|_| ProjectionError::InvalidCheckpoint)
    }

    /// Restore a versioned checkpoint for the exact client/workspace identity.
    /// Cached state is visible for recovery, but no edits may be sent or added
    /// until a runtime snapshot or validated catch-up reconciles uncertain and accepted operations.
    /// Malformed/unsupported state is an error; never replace it with an empty
    /// journal or overwrite the caller's recovery evidence.
    pub fn restore(client: ClientId, scope: &str, bytes: &[u8]) -> Result<Self, ProjectionError> {
        if bytes.len() > MAX_DOCUMENT_CHECKPOINT_BYTES {
            return Err(ProjectionError::LimitExceeded);
        }
        let mut saved: Checkpoint =
            serde_json::from_slice(bytes).map_err(|_| ProjectionError::InvalidCheckpoint)?;
        if saved.version != DOCUMENT_CHECKPOINT_VERSION
            || !valid_scope(scope)
            || saved.scope != scope
            || saved.client != client
            || saved.next_edit == 0
            || !saved.confirmed.editor_reveals.is_empty()
            || saved.journal.len() > MAX_EDITS
            || saved.durable_hint < saved.confirmed.durable_through
        {
            return Err(ProjectionError::InvalidCheckpoint);
        }
        validate_snapshot(&saved.confirmed).map_err(|_| ProjectionError::InvalidCheckpoint)?;
        let mut total = 0usize;
        let mut previous_id = 0;
        let mut previous_counter = 0;
        let mut in_flight = false;
        let confirmed_counter = saved
            .confirmed
            .client_counters
            .get(&client)
            .copied()
            .unwrap_or(0);
        for entry in &mut saved.journal {
            let status = &entry.status;
            if status.id.0 <= previous_id
                || status.id.0 >= saved.next_edit
                || (entry.accepted_once && status.key.is_none())
                || (status.recovering && !entry.accepted_once)
            {
                return Err(ProjectionError::InvalidCheckpoint);
            }
            previous_id = status.id.0;
            if let Some(key) = &status.key {
                if key.client != client || key.counter <= previous_counter {
                    return Err(ProjectionError::InvalidCheckpoint);
                }
                previous_counter = key.counter;
            }
            match &status.state {
                EditState::Queued => {}
                EditState::InFlight => {
                    if in_flight || status.key.is_none() || entry.definitively_rejected {
                        return Err(ProjectionError::InvalidCheckpoint);
                    }
                    in_flight = true;
                }
                EditState::Accepted {
                    epoch,
                    sequence,
                    exact,
                } => {
                    if !entry.accepted_once
                        || entry.definitively_rejected
                        || epoch != &saved.confirmed.epoch
                        || status
                            .key
                            .as_ref()
                            .is_none_or(|key| *sequence < key.counter)
                        || (!exact && *sequence > saved.confirmed.sequence)
                        || (!exact
                            && status
                                .key
                                .as_ref()
                                .is_some_and(|key| key.counter > confirmed_counter))
                        || (status
                            .key
                            .as_ref()
                            .is_some_and(|key| key.counter <= confirmed_counter)
                            && *sequence <= saved.durable_hint)
                    {
                        return Err(ProjectionError::InvalidCheckpoint);
                    }
                }
            }
            if entry.definitively_rejected
                != matches!(
                    &status.issue,
                    Some(EditIssue::Rejected(
                        DocumentCommandError::InvalidBatch(_)
                            | DocumentCommandError::Gone(_)
                            | DocumentCommandError::DuplicateConflict
                            | DocumentCommandError::TerminalCloseExpired
                    ))
                )
                || (entry.definitively_rejected && status.key.is_none())
                || (matches!(status.issue, Some(EditIssue::Rejected(_)))
                    && !entry.definitively_rejected)
            {
                return Err(ProjectionError::InvalidCheckpoint);
            }
            entry.bytes = batch_bytes(&entry.batch)?;
            total += entry.bytes;
            if total > MAX_JOURNAL_BYTES {
                return Err(ProjectionError::LimitExceeded);
            }
        }
        let mut projection = Self {
            layout: Box::default(),
            windows: Box::default(),
            client,
            visible: saved.confirmed.document.clone(),
            confirmed: saved.confirmed,
            editor_reveals: BTreeMap::new(),
            journal: saved.journal,
            exact_durable_edits: VecDeque::new(),
            browser_open_receipts: VecDeque::new(),
            bytes: total,
            next_edit: saved.next_edit,
            durable_hint: saved.durable_hint,
            needs_snapshot: true,
        };
        projection.rebuild();
        Ok(projection)
    }
}

fn valid_scope(scope: &str) -> bool {
    !scope.is_empty() && scope.len() <= 1024 && !scope.chars().any(char::is_control)
}

fn read_journal<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<VecDeque<Entry>, D::Error> {
    struct BoundedJournal;
    impl<'de> serde::de::Visitor<'de> for BoundedJournal {
        type Value = VecDeque<Entry>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("at most 256 recovery edits")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut sequence: A,
        ) -> Result<Self::Value, A::Error> {
            let mut entries = VecDeque::new();
            while let Some(entry) = sequence.next_element()? {
                if entries.len() == MAX_EDITS {
                    return Err(serde::de::Error::custom("recovery edit capacity exceeded"));
                }
                entries.push_back(entry);
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_seq(BoundedJournal)
}
