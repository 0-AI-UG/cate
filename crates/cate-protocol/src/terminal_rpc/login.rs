use super::*;
pub const MAX_LOGIN_TIMEOUT_MS: u32 = 8000;
pub const ENVIRONMENT_PROGRAM_ARG: &str = "environment-program";
pub const LOGIN_TIMEOUT_ARG: &str = "timeout-ms";
pub const LOGIN_OPERATION_ARG: &str = "operation";
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoginCaptureCommand {
    pub epoch: EpochId,
    pub operation: u64,
    pub environment_program: String,
    pub timeout_ms: u32,
}
impl LoginCaptureCommand {
    pub fn valid(&self) -> bool {
        self.operation != 0
            && self.timeout_ms > 0
            && self.timeout_ms <= MAX_LOGIN_TIMEOUT_MS
            && self.environment_program.starts_with('/')
            && self.environment_program.len() <= 4096
            && !self.environment_program.contains('\0')
            && !self.environment_program.split('/').any(|s| s == "..")
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LoginCaptureFailure {
    Untrusted,
    Gone,
    Capacity,
    InvalidCommand,
    UnsupportedShell,
    TimedOut,
    OutputLimit,
    Io,
    Stopped,
    Exit,
    Malformed,
    Limits,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum LoginCaptureOutcome {
    Pending,
    Captured { entries: u16 },
    Failed { reason: LoginCaptureFailure },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoginCaptureSummary {
    pub epoch: EpochId,
    pub operation: u64,
    pub outcome: LoginCaptureOutcome,
}
impl LoginCaptureSummary {
    pub fn valid(&self) -> bool {
        self.operation != 0
            && match self.outcome {
                LoginCaptureOutcome::Captured { entries } => entries > 0 && entries <= 126,
                _ => true,
            }
    }
    pub fn matches(&self, request: &LoginCaptureCommand) -> bool {
        request.valid()
            && self.valid()
            && self.epoch == request.epoch
            && self.operation == request.operation
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoginCaptureState {
    pub epoch: EpochId,
    pub configured: bool,
    pub sealed: bool,
    pub summary: Option<LoginCaptureSummary>,
}
impl LoginCaptureState {
    pub fn valid(&self) -> bool {
        (self.configured || (!self.sealed && self.summary.is_none()))
            && self.summary.as_ref().is_none_or(|s| {
                s.valid()
                    && s.epoch == self.epoch
                    && !(self.sealed && s.outcome == LoginCaptureOutcome::Pending)
            })
    }
}
