//! The worker's half of closing panels: what a close would end, and the
//! runtime's verdict on the one removal that carries the person's answers.

use super::FilesPanels;
use crate::native_ui::layout_session::editable_epoch;
use cate_client::{DocumentConnectionState, LocalEditId};
use cate_desktop::LocalReconnectSession;
use cate_model::{Batch, Discard, EpochId, PanelId};
use cate_protocol::{CloseBlocker, ClosingWork};
use tokio::sync::oneshot;

/// The reply to `Request::PrepareClose`; an error is shown to the person.
pub(in crate::native_ui) type Prepared = Result<Vec<CloseBlocker>, &'static str>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_ui) enum CloseOutcome {
    Closed,
    /// Nothing was removed: new work turned up, or the panels changed.
    Refused,
    /// The connection ended before the runtime answered.
    Unconfirmed,
}

/// Removals waiting for the runtime's verdict.
#[derive(Default)]
pub(in crate::native_ui) struct Closing(Vec<(LocalEditId, oneshot::Sender<CloseOutcome>)>);

impl Closing {
    pub async fn prepare(
        client: Option<&mut LocalReconnectSession>,
        files: &mut FilesPanels,
        epoch: &EpochId,
        panels: Vec<PanelId>,
    ) -> Prepared {
        let client = client
            .filter(|client| editable_epoch(client) == Some(epoch))
            .ok_or("The workspace cannot change its layout right now. Everything stays open.")?;
        // Text typed just now counts as unsaved once the runtime has it.
        if !files.settle(client, Some(&panels)).await {
            return Err(
                "An Editor is still sending its last change. Everything stays open. Try again.",
            );
        }
        let mut blockers = client.prepare_close(panels.clone()).await.map_err(
            |_| "The workspace did not say what is still running. Everything stays open.",
        )?;
        for panel in panels {
            files.give_up(&panel, None);
            let Some(revision) = files.undelivered(&panel) else {
                continue;
            };
            match blockers.iter_mut().find(|blocker| blocker.panel == panel) {
                Some(blocker) => blocker.stamp = only_here(&panel, revision, &blocker.stamp),
                None => blockers.push(CloseBlocker {
                    stamp: only_here(&panel, revision, ""),
                    work: ClosingWork::UnsavedFile,
                    panel,
                }),
            }
        }
        Ok(blockers)
    }

    pub async fn submit(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        files: &mut FilesPanels,
        epoch: &EpochId,
        mut batch: Batch,
        reply: oneshot::Sender<CloseOutcome>,
    ) {
        let Some(client) = client.filter(|client| editable_epoch(client) == Some(epoch)) else {
            let _ = reply.send(CloseOutcome::Unconfirmed);
            return;
        };
        // Text typed since the answer reaches the runtime before the removal,
        // which that answer then no longer covers.
        if !files.settle(client, None).await
            || !covers_only_here(client, files, &mut batch).unwrap_or(false)
        {
            let _ = reply.send(CloseOutcome::Refused);
            return;
        }
        match client.submit_held(batch) {
            Ok(edit) => self.0.push((edit, reply)),
            Err(_) => {
                let _ = reply.send(CloseOutcome::Unconfirmed);
            }
        }
    }

    pub fn reconcile(&mut self, mut client: Option<&mut LocalReconnectSession>) {
        for (edit, reply) in std::mem::take(&mut self.0) {
            match client
                .as_deref_mut()
                .map_or(Some(CloseOutcome::Unconfirmed), |client| {
                    Self::verdict(client, edit)
                }) {
                Some(outcome) => {
                    let _ = reply.send(outcome);
                }
                None => self.0.push((edit, reply)),
            }
        }
    }

    /// The runtime's answer to a held edit, which is withdrawn when refused.
    pub fn verdict(client: &mut LocalReconnectSession, edit: LocalEditId) -> Option<CloseOutcome> {
        let core = client.session().core();
        let Some(projection) = core.projection() else {
            return Some(CloseOutcome::Unconfirmed);
        };
        if projection.exact_edit_accepted(edit) {
            return Some(CloseOutcome::Closed);
        }
        let disconnected = core.state() == DocumentConnectionState::Disconnected;
        let Some(entry) = projection.pending().find(|entry| entry.id == edit) else {
            return Some(CloseOutcome::Unconfirmed);
        };
        if entry.issue.is_some() {
            // One still in flight cannot be withdrawn yet.
            return client
                .withdraw(edit)
                .is_ok()
                .then_some(CloseOutcome::Refused);
        }
        disconnected.then_some(CloseOutcome::Unconfirmed)
    }
}

/// The stamp of text that only its Editor here has, together with the stamp of
/// what the runtime holds for that panel, if anything.
fn only_here(panel: &PanelId, revision: u64, runtime: &str) -> String {
    format!("here\n{}\n{revision}\n{runtime}", panel.as_str())
}

/// Whether the answers in `batch` cover the text the runtime cannot take in
/// each panel it removes or takes to another file. Leaves the runtime's own stamps in them. `None` when
/// the removal no longer fits the document.
fn covers_only_here(
    client: &LocalReconnectSession,
    files: &mut FilesPanels,
    batch: &mut Batch,
) -> Option<bool> {
    let visible = client.session().core().projection()?.visible();
    let mut after = visible.clone();
    after.apply_batch(batch, |_| Ok(())).ok()?;
    let mut covered = true;
    for (panel, record) in &visible.panels {
        // An Editor that goes to another file leaves its text as well.
        if after
            .panels
            .get(panel)
            .is_some_and(|left| left.editor_file_path() == record.editor_file_path())
        {
            continue;
        }
        let here = files.undelivered(panel);
        let runtime = match (batch.discard.get(panel), here) {
            (Some(Discard::Work(stamp)), Some(revision)) => stamp
                .strip_prefix(&only_here(panel, revision, ""))
                .map(str::to_owned),
            // Answered for text that the runtime has taken since.
            (Some(Discard::Work(stamp)), None) if stamp.starts_with("here\n") => None,
            (_, None) => continue,
            _ => None,
        };
        if runtime.is_some() {
            files.give_up(panel, here);
        }
        match runtime {
            Some(stamp) if stamp.is_empty() => {
                batch.discard.remove(panel);
            }
            Some(stamp) => {
                batch.discard.insert(panel.clone(), Discard::Work(stamp));
            }
            None => covered = false,
        }
    }
    Some(covered)
}
