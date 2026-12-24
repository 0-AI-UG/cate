//! Keeps the highlights of one document while it is edited.
//!
//! Syntect reads a document line by line and carries its state from one line
//! to the next. Saving that state every few lines lets an edit resume just
//! before the changed text and stop at the first saved state that is the same
//! as before, so the cost of a keystroke does not grow with the document.

use std::{
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_base::input::{InputEdit, RopeExt as _};
use ropey::Rope;
use syntect::{
    parsing::{ParseState, ScopeStack, SyntaxReference},
    util::LinesWithEndings,
};

use super::syntect_backend::{Highlights, Spans};

const LINES_PER_CHECKPOINT: usize = 32;
/// Monaco leaves longer lines uncolored too.
const MAX_LINE_BYTES: usize = 20_000;

/// The parser's state before the line at `offset`.
#[derive(Clone)]
struct Checkpoint {
    offset: usize,
    state: Arc<(ParseState, ScopeStack)>,
}

pub(super) struct Document {
    pub highlights: Highlights,
    /// In order, one at the start.
    checkpoints: Vec<Checkpoint>,
    /// What an edit or a missing parse left outdated. The checkpoints behind its
    /// end follow from each other; one at its end may be where a parse stopped.
    stale: Option<Range<usize>>,
}

/// The work of one step, which needs no document.
pub(super) struct Job {
    start: Checkpoint,
    known: Vec<Checkpoint>,
}

pub(super) struct Parsed {
    range: Range<usize>,
    highlights: Highlights,
    checkpoints: Vec<Checkpoint>,
    finished: bool,
}

impl Document {
    pub fn new(syntax: &SyntaxReference) -> Self {
        Self {
            highlights: Highlights::new(),
            checkpoints: vec![Checkpoint {
                offset: 0,
                state: Arc::new((ParseState::new(syntax), ScopeStack::new())),
            }],
            stale: Some(0..usize::MAX),
        }
    }

    /// Everything is outdated, with the old highlights until it is parsed.
    pub fn invalidate(&mut self) {
        self.checkpoints.truncate(1);
        self.stale = Some(0..usize::MAX);
    }

    /// Moves what follows an edit and marks the edit outdated.
    pub fn edit(&mut self, edit: &InputEdit) {
        let (start, old_end, new_end) = (edit.start_byte, edit.old_end_byte, edit.new_end_byte);
        let delta = new_end as isize - old_end as isize;
        shift(&mut self.highlights, edit);
        self.checkpoints.retain_mut(|checkpoint| {
            if checkpoint.offset > old_end {
                checkpoint.offset = checkpoint.offset.saturating_add_signed(delta);
                return true;
            }
            checkpoint.offset <= start
        });
        let stale = self.stale.take().unwrap_or(start..old_end);
        let first = stale.start.min(start);
        let end = if stale.end > old_end {
            stale.end.saturating_add_signed(delta)
        } else {
            new_end
        };
        self.stale = Some(first..end);
    }

    /// The next step, or none when every highlight is right.
    pub fn next_job(&self) -> Option<Job> {
        let stale = self.stale.as_ref()?;
        let after = self
            .checkpoints
            .partition_point(|checkpoint| checkpoint.offset <= stale.start);
        let start = self.checkpoints[after - 1].clone();
        let known = self.checkpoints[after..]
            .iter()
            .filter(|checkpoint| checkpoint.offset > stale.end)
            .cloned()
            .collect();
        Some(Job { start, known })
    }

    /// Takes the result of a step. The text did not change since its job.
    pub fn apply(&mut self, parsed: Parsed) {
        let Parsed {
            range,
            highlights,
            checkpoints,
            finished,
        } = parsed;
        replace(&mut self.highlights, &range, highlights);
        let first = self
            .checkpoints
            .partition_point(|checkpoint| checkpoint.offset < range.start);
        let last = self.checkpoints.partition_point(|checkpoint| {
            checkpoint.offset < range.end || !finished && checkpoint.offset == range.end
        });
        self.checkpoints.splice(first..last, checkpoints);
        let end = self.stale.take().map_or(0, |stale| stale.end);
        self.stale = (!finished).then(|| range.end..end.max(range.end));
    }
}

impl Job {
    /// Parses until the state is a known one, the text ends or `budget` is
    /// spent.
    pub fn run(self, text: &Rope, budget: Duration) -> Parsed {
        let deadline = Instant::now() + budget;
        let begin = self.start.offset;
        let (mut parser, mut scopes) = (*self.start.state).clone();
        let mut known = self.known.into_iter().peekable();
        let mut checkpoints = vec![self.start];
        let mut spans = Spans::default();
        let mut offset = begin;
        let mut row = text.offset_to_point(offset).row;
        let rows = text.lines_len();
        loop {
            row += LINES_PER_CHECKPOINT;
            let end = if row >= rows {
                text.len()
            } else {
                text.line_start_offset(row)
            };
            let block = text.slice(offset..end).to_string();
            for line in LinesWithEndings::from(&block) {
                while known.next_if(|known| known.offset < offset).is_some() {}
                if known.peek().is_some_and(|known| {
                    known.offset == offset && known.state.0 == parser && known.state.1 == scopes
                }) {
                    return Parsed {
                        range: begin..offset,
                        highlights: spans.highlights,
                        checkpoints,
                        finished: true,
                    };
                }
                if line.len() <= MAX_LINE_BYTES {
                    spans.line(&mut parser, &mut scopes, line, offset);
                }
                offset += line.len();
            }
            let finished = row >= rows;
            if !finished {
                checkpoints.push(Checkpoint {
                    offset,
                    state: Arc::new((parser.clone(), scopes.clone())),
                });
            }
            if finished || Instant::now() >= deadline {
                return Parsed {
                    // Nothing is left behind the end of the text.
                    range: begin..if finished { usize::MAX } else { offset },
                    highlights: spans.highlights,
                    checkpoints,
                    finished,
                };
            }
        }
    }
}

/// Puts `new`, which lies inside `range`, in place of what was there.
fn replace(highlights: &mut Highlights, range: &Range<usize>, new: Highlights) {
    let first = highlights.partition_point(|(old, _)| old.end <= range.start);
    let last = highlights.partition_point(|(old, _)| old.start < range.end);
    let touched = &highlights[first..last.max(first)];
    let before = touched
        .first()
        .filter(|(old, _)| old.start < range.start)
        .map(|(old, name)| (old.start..range.start, *name));
    let after = touched
        .last()
        .filter(|(old, _)| old.end > range.end)
        .map(|(old, name)| (range.end..old.end, *name));
    highlights.splice(
        first..last.max(first),
        before.into_iter().chain(new).chain(after),
    );
}

/// Moves the highlights after an edit by its length. One that is edited inside
/// or at its end grows with it, so a word keeps its color while it is typed.
fn shift(highlights: &mut Highlights, edit: &InputEdit) {
    let (start, old_end) = (edit.start_byte, edit.old_end_byte);
    let delta = edit.new_end_byte as isize - old_end as isize;
    highlights.retain_mut(|(range, _)| {
        if range.start >= old_end {
            range.start = range.start.saturating_add_signed(delta);
            range.end = range.end.saturating_add_signed(delta);
        } else if range.end < start || range.end == start && old_end > start {
            // Before the edit.
        } else if range.start <= start && range.end >= old_end {
            range.end = range.end.saturating_add_signed(delta);
        } else if range.start <= start {
            // Its end was replaced.
            range.end = start;
        } else {
            // Its beginning was replaced, or all of it.
            range.start = edit.new_end_byte;
            range.end = range.end.max(old_end).saturating_add_signed(delta);
        }
        range.start < range.end
    });
}
