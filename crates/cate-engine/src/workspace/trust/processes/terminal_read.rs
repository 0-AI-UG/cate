//! The rendered text of one live terminal for `cate terminal read`.
use super::{Entry, TrustedProcessError, TrustedProcessId};
use crate::workspace::trust::TrustHandle;
use cate_protocol::external_api::TerminalText;

impl TrustHandle {
    pub(crate) async fn read_terminal_text(
        &self,
        terminal: u64,
        lines: Option<u32>,
    ) -> Result<TerminalText, TrustedProcessError> {
        self.process_work(move |_, state| {
            state
                .processes
                .entries
                .get(&TrustedProcessId(terminal))
                .and_then(Entry::visible_screen)
                .map(|screen| screen.read_text(lines))
                .ok_or(TrustedProcessError::Unknown)
        })
        .await
        .map_err(TrustedProcessError::Trust)?
    }
}
