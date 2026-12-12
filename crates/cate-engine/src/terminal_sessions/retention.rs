use super::*;
use cate_model::{Operation, Panel, TerminalCloseReceipt};
use cate_protocol::{DocumentMutation, trust_rpc::TrustCursor};
use std::collections::BTreeSet;

const MAX_REMOVED_TERMINALS: usize = 4;

pub(super) struct RemovedTerminal {
    receipt: TerminalCloseReceipt,
    trust: TrustCursor,
    archive: ArchivedPanel,
    process: TrustedProcess,
}

pub(super) struct ArchivedPanel {
    record: Panel,
    can_continue: bool,
}

pub(super) enum Retention {
    Archive {
        receipt: TerminalCloseReceipt,
        trust: TrustCursor,
        panels: BTreeMap<PanelId, ArchivedPanel>,
    },
    Restore {
        receipt: TerminalCloseReceipt,
        panels: BTreeMap<PanelId, bool>,
    },
}

pub(super) fn prepare(
    state: &State,
    change: Change<'_>,
    mutation: Option<&DocumentMutation>,
) -> Result<Option<Retention>, DocumentError> {
    let Some(mutation) = mutation else {
        return Ok(None);
    };
    let unavailable = || DocumentError::InvalidOperation("retained terminal unavailable");
    let expected = match mutation.batch.operations.as_slice() {
        [Operation::CloseRecoverableTerminal { .. } | Operation::CloseRecoverableWindow { .. }] => {
            None
        }
        [
            Operation::CompareTerminalClosure {
                closure,
                receipt,
                reopen: true,
            },
        ] => {
            let terminals: BTreeMap<_, _> = closure.terminal_panels().collect();
            if !terminals.keys().any(|id| {
                change.after.panels.contains_key(*id) && !change.before.panels.contains_key(*id)
            }) {
                return Ok(None);
            }
            let trust = ready(state).map_err(|_| unavailable())?.current();
            let retained: BTreeMap<_, _> = state
                .removed
                .iter()
                .filter(|(_, saved)| saved.receipt == *receipt)
                .collect();
            if !trust.trusted
                || receipt.epoch != mutation.epoch
                || retained.len() != terminals.len()
            {
                return Err(DocumentError::TerminalCloseExpired);
            }
            let mut panels = BTreeMap::new();
            for (id, record) in terminals {
                let saved = retained
                    .get(id)
                    .ok_or(DocumentError::TerminalCloseExpired)?;
                if saved.trust != trust.cursor || saved.archive.record != *record {
                    return Err(DocumentError::TerminalCloseExpired);
                }
                panels.insert(id.clone(), saved.archive.can_continue);
            }
            return Ok(Some(Retention::Restore {
                receipt: receipt.clone(),
                panels,
            }));
        }
        [
            Operation::CompareTerminalClosure {
                receipt,
                reopen: false,
                ..
            },
        ] => Some(receipt),
        _ => return Ok(None),
    };

    let terminals: Vec<_> = change
        .removed
        .iter()
        .filter(|id| change.before.panels[*id].kind == PanelKind::Terminal)
        .collect();
    if terminals.is_empty() {
        return Ok(None);
    }
    if terminals.len() > MAX_REMOVED_TERMINALS {
        return Err(DocumentError::InvalidOperation(
            "recoverable terminal close exceeds retention capacity",
        ));
    }
    let trust = ready(state).map_err(|_| unavailable())?;
    let observed = trust.current();
    if !observed.trusted {
        return Err(unavailable());
    }
    let mut panels = BTreeMap::new();
    for id in terminals {
        let slot = state.sessions.get(id).ok_or_else(unavailable)?;
        if expected.is_some_and(|receipt| slot.restored_from.as_ref() != Some(receipt)) {
            return Err(DocumentError::TerminalCloseExpired);
        }
        let status = slot.status.lock().unwrap_or_else(|p| p.into_inner());
        let Status::Resource(process) = &*status else {
            return Err(unavailable());
        };
        if trust
            .cached_terminal_finished(process.id())
            .map_err(|_| unavailable())?
            != Some(true)
        {
            return Err(DocumentError::GuardRejected);
        }
        panels.insert(
            id.clone(),
            ArchivedPanel {
                record: change.before.panels[id].clone(),
                can_continue: !slot.stop_requested.load(Ordering::Acquire)
                    && continuation::eligible(slot),
            },
        );
    }
    Ok(Some(Retention::Archive {
        receipt: TerminalCloseReceipt {
            epoch: mutation.epoch.clone(),
            sequence: mutation
                .base_sequence
                .checked_add(1)
                .ok_or_else(unavailable)?,
        },
        trust: observed.cursor,
        panels,
    }))
}

pub(super) fn commit(
    mut retention: Option<Retention>,
    state: &mut State,
    next: &BTreeMap<PanelId, Arc<Slot>>,
    retired: &[Arc<Slot>],
) {
    for slot in retired {
        let panel = &slot.id.panel;
        let returning = slot.returning.load(Ordering::Acquire);
        let ended = slot.stop_requested.load(Ordering::Acquire);
        let status = slot.take_retired();
        let runs_agent = matches!(&status, Status::Resource(process) if process.runs_agent());
        if !next.contains_key(panel) && !ended && (runs_agent || returning) {
            returns::closed(state, panel);
        }
        if let (
            Status::Resource(process),
            Some(Retention::Archive {
                receipt,
                trust,
                panels,
            }),
        ) = (status, retention.as_mut())
            && let Some(archive) = panels.remove(&slot.id.panel)
        {
            state.removed.insert(
                slot.id.panel.clone(),
                RemovedTerminal {
                    receipt: receipt.clone(),
                    trust: trust.clone(),
                    archive,
                    process,
                },
            );
        }
    }
    let trust = state.trust.as_ref().map(TrustHandle::current);
    let still_trusted = |saved: &RemovedTerminal| {
        trust
            .as_ref()
            .is_some_and(|trust| trust.trusted && trust.cursor == saved.trust)
    };
    if let Some(Retention::Restore { panels, .. }) = retention {
        for (id, _) in panels {
            let (Some(saved), Some(slot)) = (state.removed.remove(&id), next.get(&id)) else {
                continue;
            };
            *slot.status.lock().unwrap_or_else(|p| p.into_inner()) = if still_trusted(&saved) {
                saved.process.reopen_screen(slot.screen_subscription());
                Status::Resource(saved.process)
            } else {
                Status::Unsupported
            };
        }
    }
    let invalid: BTreeSet<_> = state
        .removed
        .iter()
        .filter(|(panel, saved)| next.contains_key(*panel) || !still_trusted(saved))
        .map(|(_, saved)| saved.receipt.sequence)
        .collect();
    state
        .removed
        .retain(|_, saved| !invalid.contains(&saved.receipt.sequence));
    while state.removed.len() > MAX_REMOVED_TERMINALS {
        let oldest = state
            .removed
            .values()
            .map(|saved| saved.receipt.sequence)
            .min()
            .expect("over-capacity retired terminals");
        state
            .removed
            .retain(|_, saved| saved.receipt.sequence != oldest);
    }
}
