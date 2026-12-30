//! When agents may have written to a checkout, and whose a changed file is.

use cate_model::{AgentProvider, WorktreeId};
use cate_protocol::terminal_rpc::SessionId;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Nanoseconds since the epoch.
pub(super) type Time = i64;
const SECOND: Time = 1_000_000_000;
/// Linux stamps files with the time of its last clock tick, so a file can look
/// this much older than the write (the slowest usual tick).
const STAMP_LAG: Time = if cfg!(target_os = "linux") {
    SECOND / 100
} else {
    0
};

/// One tool call, or a whole turn of a CLI that does not tell when its tools
/// start.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Span {
    /// The checkout it works in.
    pub root: PathBuf,
    pub source: SessionId,
    pub provider: AgentProvider,
    pub conversation: String,
    pub turn: Option<String>,
    /// The call's name for its start and its end; `None` for a turn.
    pub call: Option<String>,
    pub tool: Option<String>,
    /// The panel as it was when the span started.
    pub title: Option<String>,
    pub worktree: Option<WorktreeId>,
}

#[derive(Debug, Clone, PartialEq)]
struct Timed {
    span: Span,
    start: Time,
    end: Option<Time>,
}

/// A file's owner, and when the file changed as far as that is known.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Owner {
    /// Tells one span from another in the same capture.
    pub started: Time,
    pub span: Span,
    pub changed_at: Time,
    pub ambiguous: bool,
}

#[derive(Default)]
struct Checkout {
    /// When the last snapshot started.
    since: Option<Time>,
    /// Counts the requests for a snapshot, and up to which they were met.
    asked: u64,
    met: u64,
    taking: bool,
}

/// Spans and the snapshots they ask for.
#[derive(Default)]
pub(super) struct Spans {
    last: Time,
    /// In the order they started.
    spans: Vec<Timed>,
    checkouts: BTreeMap<PathBuf, Checkout>,
}

/// One snapshot of a checkout, being taken.
pub(super) struct Taking {
    pub root: PathBuf,
    asked: u64,
}

impl Spans {
    /// The time that files are stamped with, but always later than before:
    /// spans and snapshots stay in the order in which they happened.
    pub(super) fn now(&mut self) -> Time {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|time| Time::try_from(time.as_nanos()).ok())
            .unwrap_or_default();
        self.last = now.max(self.last + 1);
        self.last
    }

    /// A span of the same name that is still open goes on. `started`: when it
    /// began, from a CLI that tells it late.
    pub(super) fn open(&mut self, span: Span, started: Option<Time>) {
        let known = self.spans.iter().any(|open| {
            open.end.is_none()
                && open.span.source == span.source
                && open.span.conversation == span.conversation
                && open.span.call == span.call
        });
        if !known {
            let now = self.now();
            let start = started.map_or(now, |started| started.min(now));
            self.spans.push(Timed {
                span,
                start,
                end: None,
            });
        }
    }

    /// Ends the open spans that `ended` names and asks for their snapshots.
    /// Answers whether there were any.
    pub(super) fn close(&mut self, ended: impl Fn(&Span) -> bool) -> bool {
        let now = self.now();
        let mut roots = BTreeSet::new();
        for open in &mut self.spans {
            if open.end.is_none() && ended(&open.span) {
                open.end = Some(now);
                roots.insert(open.span.root.clone());
            }
        }
        for root in &roots {
            self.ask(root);
        }
        !roots.is_empty()
    }

    pub(super) fn any_open(&self) -> bool {
        self.spans.iter().any(|span| span.end.is_none())
    }

    pub(super) fn ask(&mut self, root: &Path) {
        self.checkouts.entry(root.to_owned()).or_default().asked += 1;
    }

    /// The snapshots to take now. A checkout has one at a time, and another
    /// one after it for all that was asked meanwhile.
    pub(super) fn take(&mut self) -> Vec<Taking> {
        self.checkouts
            .iter_mut()
            .filter(|(_, checkout)| !checkout.taking && checkout.asked > checkout.met)
            .map(|(root, checkout)| {
                checkout.taking = true;
                Taking {
                    root: root.clone(),
                    asked: checkout.asked,
                }
            })
            .collect()
    }

    /// The snapshot is over, also when it failed.
    pub(super) fn met(&mut self, taking: &Taking) {
        if let Some(checkout) = self.checkouts.get_mut(&taking.root) {
            checkout.met = taking.asked;
            checkout.taking = false;
        }
    }

    /// Whether the first snapshot of `root` is still to come.
    pub(super) fn is_new(&self, root: &Path) -> bool {
        self.checkouts.get(root).is_some_and(|checkout| {
            checkout.since.is_none() && checkout.met == 0 && checkout.asked > 0
        })
    }

    /// Which requests of each checkout are not met yet.
    pub(super) fn unmet(&self) -> Vec<(PathBuf, u64)> {
        self.checkouts
            .iter()
            .filter(|(_, checkout)| checkout.asked > checkout.met)
            .map(|(root, checkout)| (root.clone(), checkout.asked))
            .collect()
    }

    pub(super) fn all_met(&self, wanted: &[(PathBuf, u64)]) -> bool {
        wanted.iter().all(|(root, asked)| {
            self.checkouts
                .get(root)
                .is_none_or(|checkout| checkout.met >= *asked)
        })
    }

    /// Whose each of the changed files is, for a snapshot of `root` that
    /// started at `started` and is done now. `stamps` are the times at which
    /// the files last changed, where they are still there.
    pub(super) fn owners(
        &mut self,
        root: &Path,
        started: Time,
        stamps: &[Option<Time>],
    ) -> Vec<Vec<Owner>> {
        // The snapshot has what was written while it ran, too.
        let finished = self.now();
        let checkout = self.checkouts.entry(root.to_owned()).or_default();
        let since = checkout.since.replace(started);
        let owners = stamps
            .iter()
            .map(|stamp| self.owners_of(root, window(*stamp, since, started, finished)))
            .collect();
        self.spans
            .retain(|span| span.span.root != root || span.end.is_none_or(|end| end >= started));
        owners
    }

    fn owners_of(&self, root: &Path, (from, to): (Time, Time)) -> Vec<Owner> {
        // Of one terminal's overlapping spans (a sub-agent's call inside the
        // call that started it) the latest has it.
        let mut latest: Vec<&Timed> = Vec::new();
        for span in &self.spans {
            if span.span.root == root && span.start <= to && span.end.is_none_or(|end| end >= from)
            {
                latest.retain(|other| other.span.source != span.span.source);
                latest.push(span);
            }
        }
        latest
            .iter()
            .map(|span| Owner {
                started: span.start,
                span: span.span.clone(),
                changed_at: from.max(span.start),
                ambiguous: latest.len() > 1,
            })
            .collect()
    }
}

/// How much older than the write `stamp` can be. Some file systems keep whole
/// seconds.
fn lag(stamp: Time) -> Time {
    if stamp % SECOND == 0 {
        SECOND
    } else {
        STAMP_LAG
    }
}

/// Between which times a file changed. One that is gone, was written again
/// since, or came with a moved folder (its own stamp is older) is known only to
/// have changed between the two snapshots.
fn window(stamp: Option<Time>, since: Option<Time>, started: Time, finished: Time) -> (Time, Time) {
    match stamp {
        Some(stamp)
            if stamp <= finished && since.is_none_or(|since| stamp + lag(stamp) >= since) =>
        {
            (stamp, stamp + lag(stamp))
        }
        _ => (since.unwrap_or(started), finished),
    }
}

#[cfg(test)]
#[path = "tests/spans.rs"]
mod tests;
