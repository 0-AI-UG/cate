use super::*;

pub const MAX_TERMINAL_QUERY_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalSearchDirection {
    Next,
    Previous,
}

/// Query contents deliberately have no Debug implementation.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminalSearchRequest {
    pub search: u64,
    pub cursor: Cursor,
    pub query: String,
    pub case_sensitive: bool,
    pub direction: TerminalSearchDirection,
    pub origin: Option<TerminalTextPoint>,
}
impl TerminalSearchRequest {
    pub fn valid(&self) -> bool {
        self.search != 0
            && self.cursor.terminal != 0
            && self.cursor.viewport <= crate::terminal_screen::MAX_HISTORY_OFFSET
            && !self.query.is_empty()
            && self.query.len() <= MAX_TERMINAL_QUERY_BYTES
            && !self.query.chars().any(char::is_control)
            && self.origin.is_none_or(TerminalTextPoint::valid)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminalSearchReply {
    pub request: TerminalSearchRequest,
    pub found: Option<TerminalSelection>,
    pub wrapped: bool,
}
impl TerminalSearchReply {
    pub fn matches(&self, request: &TerminalSearchRequest) -> bool {
        request.valid()
            && &self.request == request
            && self.found.as_ref().is_none_or(|s| {
                s.valid() && s.kind == TerminalSelectionKind::Linear && s.start <= s.end
            })
            && self.found.as_ref().is_none_or(|s| {
                request.origin.is_none_or(|origin| {
                    let advances = match request.direction {
                        TerminalSearchDirection::Next => s.start > origin,
                        TerminalSearchDirection::Previous => s.start < origin,
                    };
                    advances != self.wrapped
                })
            })
            && (!self.wrapped || (self.found.is_some() && request.origin.is_some()))
    }
}
