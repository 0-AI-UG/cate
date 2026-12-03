use cate_protocol::repository_rpc::{DiffSide, FileDiff, MAX_DIFF_HUNKS, MAX_DIFF_SIDE_BYTES};
use std::str::SplitInclusive;

pub const REVIEW_DIFF_PAGE_ROWS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewDiffLine<'a> {
    pub number: usize,
    /// Original line bytes as UTF-8, including the line ending when present.
    pub text: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewDiffRow<'a> {
    pub old: Option<ReviewDiffLine<'a>>,
    pub new: Option<ReviewDiffLine<'a>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ReviewDiffPage<'a> {
    pub page: usize,
    pub page_count: usize,
    pub total_rows: usize,
    pub rows: Vec<ReviewDiffRow<'a>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReviewDiffRowsError<'a> {
    Unavailable {
        old: &'a DiffSide,
        new: &'a DiffSide,
    },
    InvalidDiff,
}

struct Span {
    old: Option<usize>,
    new: Option<usize>,
    length: usize,
}

/// A validated text diff with a compact span per contiguous group of rows.
/// Rows borrow their text from the original sides and are built only on demand.
pub struct ReviewDiffRows<'a> {
    old: &'a str,
    new: &'a str,
    spans: Vec<Span>,
    total_rows: usize,
}

impl<'a> ReviewDiffRows<'a> {
    pub fn new(diff: &'a FileDiff) -> Result<Self, ReviewDiffRowsError<'a>> {
        let (Some(old), Some(new), Some(hunks)) =
            (text(&diff.old), text(&diff.new), diff.hunks.as_ref())
        else {
            return Err(ReviewDiffRowsError::Unavailable {
                old: &diff.old,
                new: &diff.new,
            });
        };
        let invalid = ReviewDiffRowsError::InvalidDiff;
        if old.len() > MAX_DIFF_SIDE_BYTES
            || new.len() > MAX_DIFF_SIDE_BYTES
            || hunks.len() > MAX_DIFF_HUNKS
        {
            return Err(invalid);
        }

        let mut old_lines = lines(old);
        let mut new_lines = lines(new);
        let old_count = old_lines.clone().count();
        let new_count = new_lines.clone().count();
        let mut spans = Vec::with_capacity(hunks.len() * 3 + 1);
        let mut total_rows = 0;
        let mut push = |old, new, length| {
            if length != 0 {
                spans.push(Span { old, new, length });
                total_rows += length;
            }
        };
        let (mut old_offset, mut new_offset) = (0, 0);
        for hunk in hunks {
            let (old_start, old_end) = (hunk.old_start as usize, hunk.old_end as usize);
            let (new_start, new_end) = (hunk.new_start as usize, hunk.new_end as usize);
            if old_start < old_offset
                || new_start < new_offset
                || old_end < old_start
                || new_end < new_start
                || old_end > old_count
                || new_end > new_count
                || (old_start == old_end && new_start == new_end)
            {
                return Err(invalid);
            }
            let context = old_start - old_offset;
            if context != new_start - new_offset
                || !old_lines
                    .by_ref()
                    .take(context)
                    .eq(new_lines.by_ref().take(context))
            {
                return Err(invalid);
            }
            push(Some(old_offset), Some(new_offset), context);

            let removed = old_end - old_start;
            let added = new_end - new_start;
            if removed > 0 {
                let _ = old_lines.nth(removed - 1);
                push(Some(old_start), None, removed);
            }
            if added > 0 {
                let _ = new_lines.nth(added - 1);
                push(None, Some(new_start), added);
            }
            old_offset = old_end;
            new_offset = new_end;
        }
        if !old_lines.eq(new_lines) {
            return Err(invalid);
        }
        push(Some(old_offset), Some(new_offset), old_count - old_offset);
        Ok(Self {
            old,
            new,
            spans,
            total_rows,
        })
    }

    pub fn total_rows(&self) -> usize {
        self.total_rows
    }

    /// Returns up to one page of rows starting at a zero-based virtual row.
    pub fn window(&self, start: usize, count: usize) -> Vec<ReviewDiffRow<'a>> {
        self.window_in_stream(start, count, self.total_rows, true)
    }

    fn window_in_stream(
        &self,
        start: usize,
        count: usize,
        total_rows: usize,
        include_context: bool,
    ) -> Vec<ReviewDiffRow<'a>> {
        let count = count
            .min(REVIEW_DIFF_PAGE_ROWS)
            .min(total_rows.saturating_sub(start));
        let mut rows = Vec::with_capacity(count);
        if count == 0 {
            return rows;
        }
        let end = start + count;
        let mut old = LineCursor::new(self.old);
        let mut new = LineCursor::new(self.new);
        let mut offset = 0;
        for span in &self.spans {
            if !include_context && span.old.is_some() && span.new.is_some() {
                continue;
            }
            let from = start.saturating_sub(offset);
            let to = (end - offset).min(span.length);
            for index in from..to {
                rows.push(ReviewDiffRow {
                    old: span.old.map(|start| old.line(start + index)),
                    new: span.new.map(|start| new.line(start + index)),
                });
            }
            offset += span.length;
            if offset >= end {
                break;
            }
        }
        rows
    }

    /// Clamps to the last page after a diff shrinks. An empty diff has one page.
    pub fn page(&self, requested_page: usize) -> ReviewDiffPage<'a> {
        self.page_in_stream(requested_page, self.total_rows, true)
    }

    /// Page through added and removed lines, retaining their source-side line numbers.
    pub fn page_without_context(&self, requested_page: usize) -> ReviewDiffPage<'a> {
        let total_rows = self
            .spans
            .iter()
            .filter(|span| span.old.is_none() || span.new.is_none())
            .map(|span| span.length)
            .sum();
        self.page_in_stream(requested_page, total_rows, false)
    }

    fn page_in_stream(
        &self,
        requested_page: usize,
        total_rows: usize,
        include_context: bool,
    ) -> ReviewDiffPage<'a> {
        let page_count = total_rows.div_ceil(REVIEW_DIFF_PAGE_ROWS).max(1);
        let page = requested_page.min(page_count - 1);
        ReviewDiffPage {
            page,
            page_count,
            total_rows,
            rows: self.window_in_stream(
                page * REVIEW_DIFF_PAGE_ROWS,
                REVIEW_DIFF_PAGE_ROWS,
                total_rows,
                include_context,
            ),
        }
    }
}

fn text(side: &DiffSide) -> Option<&str> {
    match side {
        DiffSide::Missing => Some(""),
        DiffSide::Text { text } => Some(text),
        _ => None,
    }
}

fn lines(text: &str) -> SplitInclusive<'_, char> {
    text.split_inclusive('\n')
}

struct LineCursor<'a> {
    lines: SplitInclusive<'a, char>,
    next: usize,
}

impl<'a> LineCursor<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            lines: lines(text),
            next: 0,
        }
    }

    fn line(&mut self, index: usize) -> ReviewDiffLine<'a> {
        let text = self.lines.nth(index - self.next).expect("validated span");
        self.next = index + 1;
        ReviewDiffLine {
            number: self.next,
            text,
        }
    }
}
