//! Whether a listed workspace can be reached, or belongs to a computer that
//! cannot say (Electron `placement`). After a dropped connection nothing moves
//! for a short while, so a blip moves no row.
use super::{ComputerKind, ListedComputer};
use std::time::{Duration, Instant};

/// How long a dropped connection counts as reachable.
pub const RECONNECT_GRACE: Duration = Duration::from_secs(60);

/// A computer's connection, or a workspace's, as this device sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComputerState {
    Connecting,
    Connected,
    /// `last_seen` is when it was last connected.
    Offline {
        last_seen: Option<Instant>,
        error: Option<String>,
    },
    /// It speaks another protocol: nothing but an update answers.
    Incompatible {
        version: String,
    },
    /// Stopped on purpose.
    Stopped,
    Refused {
        message: String,
        unpaired: bool,
    },
    Closed,
}

/// A dropped connection still in its grace: shown as reconnecting.
pub fn reconnecting(state: Option<&ComputerState>, now: Instant) -> bool {
    matches!(state, Some(ComputerState::Offline { last_seen: Some(seen), .. })
        if now.duration_since(*seen) < RECONNECT_GRACE)
}

fn arriving(state: Option<&ComputerState>, now: Instant) -> bool {
    matches!(
        state,
        Some(ComputerState::Connecting | ComputerState::Connected)
    ) || reconnecting(state, now)
}

/// Whether a listed workspace can be reached: `open` on `computer`, with this
/// device's own connection to it in `connection`.
pub fn reachable(
    open: bool,
    connection: Option<&ComputerState>,
    computer: &ListedComputer,
    now: Instant,
) -> bool {
    if open || computer.live || computer.kind == ComputerKind::This {
        return true;
    }
    arriving(computer.state.as_ref(), now)
        // Closed: being closed, it leaves the list in a moment.
        || matches!(connection, Some(ComputerState::Closed))
        || arriving(connection, now)
}

/// When the placement changes by time alone.
pub fn placement_changes_at(state: Option<&ComputerState>, now: Instant) -> Option<Instant> {
    match state {
        Some(ComputerState::Offline {
            last_seen: Some(seen),
            ..
        }) => Some(*seen + RECONNECT_GRACE).filter(|at| *at > now),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn computer(kind: ComputerKind, live: bool, state: Option<ComputerState>) -> ListedComputer {
        ListedComputer {
            update: None,
            key: "paired:ab".into(),
            kind,
            name: "Studio".into(),
            state,
            live,
            devices: Vec::new(),
            network: None,
        }
    }

    #[test]
    fn a_dropped_computer_stays_reachable_for_a_minute() {
        let seen = Instant::now();
        let offline = ComputerState::Offline {
            last_seen: Some(seen),
            error: None,
        };
        let away = computer(ComputerKind::Paired, false, Some(offline.clone()));
        let at = |after| seen + Duration::from_secs(after);
        assert!(reachable(false, None, &away, at(59)));
        assert!(!reachable(false, None, &away, at(60)));
        assert!(reachable(true, None, &away, at(600)), "it said open");
        assert_eq!(placement_changes_at(Some(&offline), at(1)), Some(at(60)));
        assert_eq!(placement_changes_at(Some(&offline), at(60)), None);
        let unasked = computer(ComputerKind::Ssh, false, None);
        assert!(!reachable(false, None, &unasked, seen));
        assert!(reachable(
            false,
            Some(&ComputerState::Connecting),
            &unasked,
            seen
        ));
    }
}
