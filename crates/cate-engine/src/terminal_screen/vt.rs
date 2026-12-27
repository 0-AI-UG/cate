//! The screen as a second terminal can continue it: one VT snapshot at the
//! PTY's grid, then the program's own bytes. Terminal output is untrusted, so
//! a viewer only gets what draws; nothing that makes a terminal answer.

mod filter;
mod snapshot;

pub(super) use filter::Filter;

use super::TerminalScreen;
use cate_protocol::terminal_screen::Size;
use std::{
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::{Duration, Instant},
};

/// A viewer that stays behind this long is dropped and attaches again.
const VIEWER_LAG: Duration = Duration::from_secs(5);
/// The output one viewer may leave waiting before it is dropped.
const VIEWER_BACKLOG: usize = 1024 * 1024;

struct Waiting {
    bytes: Vec<u8>,
    since: Instant,
    /// The viewer starts over with a snapshot.
    stale: bool,
}

/// What one viewer has yet to take.
pub(crate) struct VtTap {
    waiting: Mutex<Waiting>,
    scrollback: u16,
}

impl VtTap {
    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn push(&self, bytes: &[u8]) {
        let mut waiting = self.waiting();
        if waiting.stale || bytes.is_empty() {
            return;
        }
        if waiting.bytes.is_empty() {
            waiting.since = Instant::now();
        }
        if waiting.bytes.len() + bytes.len() > VIEWER_BACKLOG
            || waiting.since.elapsed() > VIEWER_LAG
        {
            waiting.stale = true;
            waiting.bytes = Vec::new();
            return;
        }
        waiting.bytes.extend_from_slice(bytes);
    }

    pub(crate) fn restart(&self) {
        let mut waiting = self.waiting();
        waiting.stale = true;
        waiting.bytes = Vec::new();
    }
}

/// The next bytes of one viewer. A `reset` means: clear the screen, take this
/// grid, then these bytes.
pub(crate) struct VtChunk {
    pub reset: Option<Size>,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
pub(super) struct Taps(Vec<Weak<VtTap>>);

impl Taps {
    pub(super) fn push(&mut self, bytes: &[u8]) {
        self.0.retain(|tap| {
            let tap = tap.upgrade();
            if let Some(tap) = &tap {
                tap.push(bytes);
            }
            tap.is_some()
        });
    }

    /// What the viewers have no longer leads to the screen.
    pub(super) fn restart(&mut self) {
        for tap in self.0.iter().filter_map(Weak::upgrade) {
            tap.restart();
        }
    }
}

impl TerminalScreen {
    /// A viewer whose first chunk is the screen with at most `scrollback`
    /// lines above it.
    pub(crate) fn vt_attach(&mut self, scrollback: u16) -> Arc<VtTap> {
        let tap = Arc::new(VtTap {
            waiting: Mutex::new(Waiting {
                bytes: Vec::new(),
                since: Instant::now(),
                stale: true,
            }),
            scrollback,
        });
        self.vt_taps.0.push(Arc::downgrade(&tap));
        tap
    }

    /// Takes what `tap` waits for. The screen cannot move meanwhile, so
    /// nothing is lost or repeated between a snapshot and what follows it.
    pub(crate) fn vt_take(&self, tap: &VtTap) -> Option<VtChunk> {
        let mut waiting = tap.waiting();
        if std::mem::take(&mut waiting.stale) {
            waiting.bytes = Vec::new();
            let mut bytes = snapshot::serialize(&self.term, tap.scrollback);
            self.vt_filter.replay(&mut bytes);
            return Some(VtChunk {
                reset: Some(Size {
                    rows: self.size.rows,
                    cols: self.size.cols,
                    pixel_width: self.size.pixel_width,
                    pixel_height: self.size.pixel_height,
                }),
                bytes,
            });
        }
        (!waiting.bytes.is_empty()).then(|| VtChunk {
            reset: None,
            bytes: std::mem::take(&mut waiting.bytes),
        })
    }
}

#[cfg(test)]
mod tests;
