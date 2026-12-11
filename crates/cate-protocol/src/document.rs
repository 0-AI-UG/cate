use cate_model::{Batch, ClientId, Document, EpochId, FilePath, PanelId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationKey {
    pub client: ClientId,
    pub counter: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentMutation {
    pub epoch: EpochId,
    pub base_sequence: u64,
    pub key: OperationKey,
    pub batch: Batch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentAck {
    pub epoch: EpochId,
    pub sequence: u64,
    pub durable_through: u64,
    pub replayed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PersistenceProblem {
    ExternalEdit,
    Io,
    UncertainDurability,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DocumentWarning {
    QuarantinedState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentSnapshot {
    pub epoch: EpochId,
    pub sequence: u64,
    pub durable_through: u64,
    pub document: Document,
    pub client_counters: BTreeMap<ClientId, u64>,
    /// Sum of the counters of retired clients; with `client_counters` it
    /// adds up to `sequence`.
    #[serde(default)]
    pub retired_counters: u64,
    pub warnings: Vec<DocumentWarning>,
    pub persistence_problem: Option<PersistenceProblem>,
    /// Positions refer to the Editor files in this same snapshot.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub editor_reveals: BTreeMap<PanelId, EditorRevealPosition>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorRevealPosition {
    pub line: u32,
    pub column: Option<u32>,
    pub seq: u64,
}

impl EditorRevealPosition {
    pub fn valid(self) -> bool {
        self.line > 0 && self.column.is_none_or(|column| column > 0) && self.seq > 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorRevealRequest {
    pub panel: PanelId,
    pub path: FilePath,
    pub line: u32,
    pub column: Option<u32>,
    pub seq: u64,
}

impl EditorRevealRequest {
    pub fn position(&self) -> EditorRevealPosition {
        EditorRevealPosition {
            line: self.line,
            column: self.column,
            seq: self.seq,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DocumentEvent {
    Applied {
        epoch: EpochId,
        sequence: u64,
        key: OperationKey,
        batch: Batch,
    },
    Durable {
        epoch: EpochId,
        through: u64,
    },
    PersistenceBlocked {
        epoch: EpochId,
        problem: PersistenceProblem,
    },
    EditorReveal {
        epoch: EpochId,
        reveal: EditorRevealRequest,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", content = "detail", rename_all = "camelCase")]
pub enum DocumentCommandError {
    StaleEpoch,
    StaleBase {
        current: u64,
    },
    CounterGap {
        expected: u64,
    },
    DuplicateConflict,
    ReceiptExpired,
    InvalidBatch(String),
    /// The batch names a document target that no longer exists.
    Gone(String),
    TerminalCloseExpired,
    LimitExceeded,
    PersistenceBlocked,
    PersistenceFailure,
    Stopped,
}
