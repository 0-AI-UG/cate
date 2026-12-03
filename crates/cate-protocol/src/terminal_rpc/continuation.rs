use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContinueShellRequest {
    pub session: SessionId,
    pub operation: u64,
    pub source: Cursor,
}
impl ContinueShellRequest {
    pub fn valid(&self) -> bool {
        valid_source(&self.session, self.operation, &self.source)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContinueShellReply {
    pub request: ContinueShellRequest,
    pub resolution: ShellResolution,
    pub outcome: LaunchOutcome,
}
impl ContinueShellReply {
    pub fn matches(&self, request: &ContinueShellRequest) -> bool {
        request.valid()
            && &self.request == request
            && self.resolution.valid()
            && valid_outcome(&request.source, &self.outcome)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResumeAgentRequest {
    pub session: SessionId,
    pub operation: u64,
    pub source: Cursor,
}
impl ResumeAgentRequest {
    pub fn valid(&self) -> bool {
        valid_source(&self.session, self.operation, &self.source)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResumeAgentReply {
    pub request: ResumeAgentRequest,
    pub outcome: LaunchOutcome,
}
impl ResumeAgentReply {
    pub fn matches(&self, request: &ResumeAgentRequest) -> bool {
        request.valid() && &self.request == request && valid_outcome(&request.source, &self.outcome)
    }
}

fn valid_source(session: &SessionId, operation: u64, source: &Cursor) -> bool {
    session.valid()
        && operation != 0
        && source.epoch == session.epoch
        && source.terminal != 0
        && source.viewport <= crate::terminal_screen::MAX_HISTORY_OFFSET
}

fn valid_outcome(source: &Cursor, outcome: &LaunchOutcome) -> bool {
    match outcome {
        LaunchOutcome::Started { terminal } => *terminal != 0 && *terminal != source.terminal,
        LaunchOutcome::Rejected { .. } => true,
    }
}
