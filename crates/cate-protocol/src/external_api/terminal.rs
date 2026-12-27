use super::*;
use crate::terminal_rpc as rpc;
pub const TEXT_ARG: &str = "text";
pub const PROGRAM_ARG: &str = "program";
pub const ARG_ARG: &str = "arg";
pub const ENV_ARG: &str = "env";
pub const DISCARD_ARG: &str = "discard";
pub const HISTORY_ARG: &str = "history-lines";
pub const ROWS_ARG: &str = "rows";
pub const COLS_ARG: &str = "cols";
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalResolve {
    pub selector: Option<String>,
}
impl TerminalResolve {
    pub fn valid(&self) -> bool {
        self.selector.as_ref().is_none_or(|s| valid_selector(s))
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalResource {
    pub session: SessionId,
    pub terminal: u64,
}
impl TerminalResource {
    pub fn valid(&self) -> bool {
        self.session.valid() && self.terminal != 0
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlCursor {
    pub caller: SessionId,
    pub sequence: u64,
}
impl ControlCursor {
    pub fn valid(&self) -> bool {
        self.caller.valid()
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum TerminalTarget {
    Resolve { selector: Option<String> },
    Bound { resource: TerminalResource },
}
/// No Debug: input can contain private user text.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlRequest {
    pub expected: ControlCursor,
    pub target: TerminalTarget,
    pub action: rpc::TerminalAction,
}
impl ControlRequest {
    pub fn valid(&self) -> bool {
        self.expected.valid()
            && self.expected.sequence != u64::MAX
            && match &self.target {
                TerminalTarget::Resolve { selector } => {
                    selector.as_ref().is_none_or(|s| valid_selector(s))
                }
                TerminalTarget::Bound { resource } => {
                    resource.valid() && resource.session.epoch == self.expected.caller.epoch
                }
            }
            && match &self.action {
                rpc::TerminalAction::Input { bytes } => {
                    !bytes.is_empty() && bytes.len() <= rpc::MAX_INPUT_BYTES
                }
                rpc::TerminalAction::Resize { size } => size.cells().is_some(),
                // Theme colors belong to the workspace client, not external callers.
                rpc::TerminalAction::SetPalette { .. } | rpc::TerminalAction::Fit { .. } => false,
            }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ControlRejection {
    Target { rejection: TargetRejection },
    Gone,
    NotRunning,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ControlOutcome {
    Completed { outcome: rpc::TerminalOutcome },
    Rejected { reason: ControlRejection },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlReply {
    pub cursor: ControlCursor,
    pub resource: Option<TerminalResource>,
    pub outcome: ControlOutcome,
}
impl ControlReply {
    pub fn matches(&self, request: &ControlRequest) -> bool {
        request.valid()
            && self.cursor.valid()
            && self.cursor.caller == request.expected.caller
            && request.expected.sequence.checked_add(1) == Some(self.cursor.sequence)
            && self
                .resource
                .as_ref()
                .is_none_or(|r| r.valid() && r.session.epoch == self.cursor.caller.epoch)
            && match (&request.target, &self.resource) {
                (TerminalTarget::Bound { resource }, Some(actual)) => resource == actual,
                _ => true,
            }
            && match &self.outcome {
                ControlOutcome::Rejected {
                    reason: ControlRejection::Target { rejection },
                } => {
                    matches!(request.target, TerminalTarget::Resolve { .. })
                        && rejection.valid()
                        && self.resource.is_none()
                }
                ControlOutcome::Rejected { .. } => true,
                ControlOutcome::Completed { outcome } => {
                    self.resource.is_some()
                        && match (outcome, &request.action) {
                            (
                                rpc::TerminalOutcome::Input { accepted },
                                rpc::TerminalAction::Input { bytes },
                            ) => *accepted as usize <= bytes.len(),
                            (rpc::TerminalOutcome::Resized, rpc::TerminalAction::Resize { .. })
                            | (rpc::TerminalOutcome::Rejected { .. }, _) => true,
                            _ => false,
                        }
                }
            }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalInspection {
    pub selection: PanelReply,
    pub session: Option<rpc::SessionInfo>,
    pub native: Option<rpc::TerminalInfo>,
}
impl TerminalInspection {
    pub fn matches(&self, request: &TerminalResolve) -> bool {
        request.valid()
            && self.selection.matches(&PanelRequest {
                target: request.selector.clone(),
                kind: Some(PanelKind::Terminal),
            })
            && match &self.selection.resolution {
                PanelResolution::Rejected { .. } => self.session.is_none() && self.native.is_none(),
                PanelResolution::Resolved { panel, .. } => {
                    self.session.as_ref().is_some_and(|session| {
                        session.id.panel == panel.id
                            && session.id.epoch == self.selection.caller.epoch
                            && rpc::SessionCatalog {
                                epoch: session.id.epoch.clone(),
                                sessions: vec![session.clone()],
                            }
                            .valid()
                            && match (&self.native, session.terminal) {
                                (None, None) => true,
                                (None, Some(_)) => session.state == rpc::SessionState::Unavailable,
                                (Some(native), Some(terminal)) => {
                                    native.cursor.terminal == terminal
                                        && rpc::TerminalCatalog {
                                            epoch: session.id.epoch.clone(),
                                            terminals: vec![native.clone()],
                                        }
                                        .valid()
                                }
                                _ => false,
                            }
                    })
                }
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum SessionPreparationOutcome {
    Bound { session: rpc::SessionInfo },
    Rejected { rejection: TargetRejection },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionPreparation {
    pub caller: SessionId,
    pub outcome: SessionPreparationOutcome,
    pub source: Option<crate::terminal_screen::Cursor>,
}
impl SessionPreparation {
    pub fn matches(&self, request: &TerminalResolve) -> bool {
        request.valid()
            && self.caller.valid()
            && match &self.outcome {
                SessionPreparationOutcome::Rejected { rejection } => {
                    rejection.valid() && self.source.is_none()
                }
                SessionPreparationOutcome::Bound { session } => {
                    session.id.epoch == self.caller.epoch
                        && self.source.as_ref().is_none_or(|c| {
                            c.epoch == session.id.epoch
                                && Some(c.terminal) == session.terminal
                                && c.terminal != 0
                                && c.viewport == 0
                        })
                        && request
                            .selector
                            .as_ref()
                            .is_none_or(|s| session.id.panel.as_str().starts_with(s))
                        && rpc::SessionCatalog {
                            epoch: self.caller.epoch.clone(),
                            sessions: vec![session.clone()],
                        }
                        .valid()
                }
            }
    }
}

pub const LINES_ARG: &str = "lines";
/// The most rendered text one `cate terminal read` returns; a longer read
/// keeps its last lines.
pub const MAX_TERMINAL_READ_BYTES: usize = 512 * 1024;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalReadRequest {
    pub selector: Option<String>,
    /// Only the last `lines` lines.
    pub lines: Option<u32>,
}
impl TerminalReadRequest {
    pub fn valid(&self) -> bool {
        self.selector.as_ref().is_none_or(|s| valid_selector(s))
            && self.lines.is_none_or(|lines| lines > 0)
    }
}
/// The screen and scrollback of the active buffer as text: soft-wrapped rows
/// join the line they continue and trailing empty rows are dropped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalText {
    /// The alternate screen of a full-screen program, which has no scrollback.
    pub alternate: bool,
    pub text: String,
    /// Earlier lines were left out to fit the reply.
    pub truncated: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalReadReply {
    pub selection: PanelReply,
    pub text: Option<TerminalText>,
}
impl TerminalReadReply {
    pub fn matches(&self, request: &TerminalReadRequest) -> bool {
        request.valid()
            && self.selection.matches(&PanelRequest {
                target: request.selector.clone(),
                kind: Some(PanelKind::Terminal),
            })
            && match (&self.selection.resolution, &self.text) {
                (PanelResolution::Rejected { .. }, None) => true,
                (PanelResolution::Resolved { .. }, Some(text)) => {
                    text.text.len() <= MAX_TERMINAL_READ_BYTES
                        && request
                            .lines
                            .is_none_or(|lines| text.text.split('\n').count() <= lines as usize)
                }
                _ => false,
            }
    }
}
