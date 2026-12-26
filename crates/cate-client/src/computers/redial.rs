//! How a shell keeps dialing a computer it follows.
use super::ComputerState;
use std::{
    io,
    time::{Duration, Instant},
};

/// The waits between the dials of a computer that does not answer: they
/// double from the first to the longest.
const FIRST: Duration = Duration::from_millis(250);
const MAX: Duration = Duration::from_secs(8);

#[derive(Debug)]
pub struct Redial(Duration);

impl Default for Redial {
    fn default() -> Self {
        Self(FIRST)
    }
}

impl Redial {
    /// The wait before the next dial. `reached` says that the last one got
    /// the list, so an earlier outage no longer counts.
    pub fn after(&mut self, reached: bool) -> Duration {
        if reached {
            self.0 = FIRST;
        }
        let wait = self.0;
        self.0 = (wait * 2).min(MAX);
        wait
    }
}

/// What a dial or connection that failed means for its computer: `refused`
/// when the computer refused this device, else it is offline.
pub fn lost(
    error: &io::Error,
    last_seen: Option<Instant>,
    refused: impl FnOnce() -> ComputerState,
) -> ComputerState {
    if error.kind() == io::ErrorKind::PermissionDenied {
        refused()
    } else {
        ComputerState::Offline {
            last_seen,
            error: Some(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redials_slow_down_until_the_list_was_received_again() {
        let mut redial = Redial::default();
        let waits: Vec<_> = (0..8).map(|_| redial.after(false).as_millis()).collect();
        assert_eq!(waits, [250, 500, 1000, 2000, 4000, 8000, 8000, 8000]);
        assert_eq!(redial.after(true), FIRST);
        assert_eq!(redial.after(false), FIRST * 2);
    }
}
