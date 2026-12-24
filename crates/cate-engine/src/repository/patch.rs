//! One file's change as the lines a tool or Git reports: what was removed and
//! added, with its context.

use cate_protocol::{
    agent_rpc::{EDIT_DIFF_PAGE_ROWS, EditSection},
    repository_rpc::{DiffHunk, DiffSide, FileDiff, MAX_DIFF_SIDE_BYTES},
};
use gix::diff::blob::{Algorithm, InternedInput, diff_with_slider_heuristics};
use std::fmt::Write as _;

/// Unchanged lines kept around each change of a whole-file comparison.
const CONTEXT_LINES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Context,
    Added,
    Removed,
}

impl Kind {
    fn mark(self) -> char {
        match self {
            Self::Context => ' ',
            Self::Added => '+',
            Self::Removed => '-',
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    kind: Kind,
    /// Without its line ending, so that CRLF and LF text compare equal.
    text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Hunk {
    /// One-based, as unified diffs count.
    old_start: u32,
    new_start: u32,
    lines: Vec<Line>,
}

impl Hunk {
    fn count(&self, absent: Kind) -> usize {
        self.lines.iter().filter(|line| line.kind != absent).count()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Patch {
    hunks: Vec<Hunk>,
}

/// Consecutive changed lines. Two patches make the same change when one
/// contains the other's blocks, whatever their context and line numbers.
pub(crate) type Blocks = Vec<Vec<String>>;

fn lines(text: &str) -> Vec<&str> {
    text.lines().collect()
}

/// The changed ranges between two texts, compared line by line.
fn changes(old: &[&str], new: &[&str]) -> Vec<(std::ops::Range<usize>, std::ops::Range<usize>)> {
    let join = |lines: &[&str]| {
        lines.iter().fold(String::new(), |mut text, line| {
            text.push_str(line);
            text.push('\n');
            text
        })
    };
    let (old, new) = (join(old), join(new));
    let input = InternedInput::new(old.as_str(), new.as_str());
    diff_with_slider_heuristics(Algorithm::Histogram, &input)
        .hunks()
        .map(|hunk| {
            (
                hunk.before.start as usize..hunk.before.end as usize,
                hunk.after.start as usize..hunk.after.end as usize,
            )
        })
        .collect()
}

impl Patch {
    /// The change between two pieces of a file whose place is not known. All
    /// unchanged lines stay as context.
    pub(crate) fn fragment(old: &str, new: &str) -> Self {
        Self::compare(old, new, usize::MAX)
    }

    /// The change between two whole files, with real line numbers.
    pub(crate) fn whole(old: &str, new: &str) -> Self {
        Self::compare(old, new, CONTEXT_LINES)
    }

    fn compare(old: &str, new: &str, context: usize) -> Self {
        let (old, new) = (lines(old), lines(new));
        let changes = changes(&old, &new);
        let mut hunks: Vec<Hunk> = Vec::new();
        // The first old line not written yet, and whether the last hunk goes on.
        let (mut at, mut joined) = (0, false);
        for (index, (removed, added)) in changes.iter().enumerate() {
            if !joined {
                let lead = context.min(removed.start - at);
                at = removed.start - lead;
                hunks.push(Hunk {
                    old_start: line_number(at),
                    new_start: line_number(added.start - lead),
                    lines: Vec::new(),
                });
            }
            let hunk = hunks.last_mut().expect("a hunk is open");
            hunk.push(Kind::Context, &old[at..removed.start]);
            hunk.push(Kind::Removed, &old[removed.clone()]);
            hunk.push(Kind::Added, &new[added.clone()]);
            at = removed.end;
            let next = changes.get(index + 1).map(|next| next.0.start);
            // Changes whose contexts touch share one hunk.
            joined = next.is_some_and(|next| next - at <= context.saturating_mul(2));
            if !joined {
                let trail = context.min(old.len() - at);
                hunk.push(Kind::Context, &old[at..at + trail]);
                at += trail;
            }
        }
        Self { hunks }
    }

    /// Unified hunks. Lines before the first hunk are file headers.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut hunks: Vec<Hunk> = Vec::new();
        for line in text.lines() {
            if let Some(ranges) = line.strip_prefix("@@ ") {
                let mut ranges = ranges.split_whitespace();
                hunks.push(Hunk {
                    old_start: start(ranges.next()?, '-')?,
                    new_start: start(ranges.next()?, '+')?,
                    lines: Vec::new(),
                });
                continue;
            }
            let Some(hunk) = hunks.last_mut() else {
                continue;
            };
            let kind = match line.as_bytes().first() {
                // The marker of a missing final newline is no content.
                Some(b'\\') => continue,
                Some(b'+') => Kind::Added,
                Some(b'-') => Kind::Removed,
                Some(b' ') => Kind::Context,
                // Some tools strip the space of an empty context line.
                None => {
                    hunk.push(Kind::Context, &[""]);
                    continue;
                }
                _ => return None,
            };
            hunk.push(kind, &[&line[1..]]);
        }
        Some(Self { hunks })
    }

    /// One hunk of an apply-patch section, whose place is not reported.
    pub(crate) fn section<'a>(lines: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        let mut text = String::from("@@ -1 +1 @@\n");
        for line in lines {
            text.push_str(line);
            text.push('\n');
        }
        Self::parse(&text)
    }

    pub(crate) fn join(&mut self, other: Self) {
        self.hunks.extend(other.hunks);
    }

    /// Whether any line was added or removed.
    pub(crate) fn changes_lines(&self) -> bool {
        self.counts() != (0, 0)
    }

    pub(crate) fn counts(&self) -> (u32, u32) {
        let count = |kind| {
            let lines = self.hunks.iter().flat_map(|hunk| &hunk.lines);
            u32::try_from(lines.filter(|line| line.kind == kind).count()).unwrap_or(u32::MAX)
        };
        (count(Kind::Added), count(Kind::Removed))
    }

    pub(crate) fn blocks(&self) -> Blocks {
        let mut blocks = Blocks::new();
        for hunk in &self.hunks {
            let mut open = false;
            for line in &hunk.lines {
                if line.kind == Kind::Context {
                    open = false;
                    continue;
                }
                if !open {
                    blocks.push(Vec::new());
                    open = true;
                }
                let block = blocks.last_mut().expect("a block is open");
                block.push(format!("{}{}", line.kind.mark(), line.text));
            }
        }
        blocks
    }

    /// Unified hunks, which [`Self::parse`] reads back.
    pub(crate) fn text(&self) -> String {
        let mut text = String::new();
        for hunk in &self.hunks {
            let _ = writeln!(
                text,
                "@@ -{},{} +{},{} @@",
                hunk.old_start,
                hunk.count(Kind::Added),
                hunk.new_start,
                hunk.count(Kind::Removed),
            );
            for line in &hunk.lines {
                text.push(line.kind.mark());
                text.push_str(&line.text);
                text.push('\n');
            }
        }
        text
    }

    /// The lines of one page and how many pages there are. `placed` adds where
    /// in the file each piece is.
    pub(crate) fn page(
        &self,
        page: usize,
        placed: bool,
    ) -> Option<(FileDiff, Vec<EditSection>, usize)> {
        // A page ends at its row limit, or before its text would outgrow a
        // side. A line too long for any side has a page of its own.
        let (mut pages, mut rows, mut bytes) = (Vec::new(), 0, 0);
        let mut first = (0, 0);
        for (index, hunk) in self.hunks.iter().enumerate() {
            for (offset, line) in hunk.lines.iter().enumerate() {
                let size = line.text.len() + 1;
                if rows == EDIT_DIFF_PAGE_ROWS || (rows > 0 && bytes + size > MAX_DIFF_SIDE_BYTES) {
                    pages.push((first, rows));
                    (first, rows, bytes) = ((index, offset), 0, 0);
                }
                rows += 1;
                bytes += size;
            }
        }
        if rows > 0 {
            pages.push((first, rows));
        }
        let &((hunk, offset), rows) = pages.get(page)?;
        let (mut old, mut new) = (String::new(), String::new());
        let (mut old_rows, mut new_rows) = (0, 0);
        let (mut hunks, mut sections): (Vec<DiffHunk>, Vec<EditSection>) = Default::default();
        let mut left = rows;
        for (index, hunk) in self.hunks.iter().enumerate().skip(hunk) {
            let skipped = if index == pages[page].0.0 { offset } else { 0 };
            let before = |absent| {
                let lines = hunk.lines[..skipped].iter();
                u32::try_from(lines.filter(|line| line.kind != absent).count()).unwrap_or(u32::MAX)
            };
            if placed && left > 0 {
                sections.push(EditSection {
                    old: old_rows,
                    new: new_rows,
                    old_start: hunk.old_start.saturating_add(before(Kind::Added)),
                    new_start: hunk.new_start.saturating_add(before(Kind::Removed)),
                });
            }
            let mut change: Option<DiffHunk> = None;
            for line in hunk.lines[skipped..].iter().take(left) {
                left -= 1;
                if line.kind == Kind::Context {
                    hunks.extend(change.take());
                } else {
                    change.get_or_insert(DiffHunk {
                        old_start: old_rows,
                        old_end: old_rows,
                        new_start: new_rows,
                        new_end: new_rows,
                    });
                }
                if line.kind != Kind::Added {
                    old.push_str(&line.text);
                    old.push('\n');
                    old_rows += 1;
                }
                if line.kind != Kind::Removed {
                    new.push_str(&line.text);
                    new.push('\n');
                    new_rows += 1;
                }
                if let Some(change) = &mut change {
                    // An addition before a removal starts the next change.
                    if line.kind == Kind::Removed && change.new_end > change.new_start {
                        hunks.push(change.clone());
                        (change.old_start, change.new_start) = (change.old_end, change.new_end);
                    }
                    (change.old_end, change.new_end) = (old_rows, new_rows);
                }
            }
            hunks.extend(change);
            if left == 0 {
                break;
            }
        }
        let side = |text: String| {
            if text.len() > MAX_DIFF_SIDE_BYTES {
                DiffSide::TooLarge
            } else {
                DiffSide::Text { text }
            }
        };
        let (old, new) = (side(old), side(new));
        let readable = !matches!(
            (&old, &new),
            (DiffSide::TooLarge, _) | (_, DiffSide::TooLarge)
        );
        let diff = FileDiff {
            old,
            new,
            hunks: readable.then_some(hunks),
        };
        Some((diff, sections, pages.len()))
    }
}

impl Hunk {
    fn push(&mut self, kind: Kind, lines: &[&str]) {
        self.lines.extend(lines.iter().map(|line| Line {
            kind,
            text: line.strip_suffix('\r').unwrap_or(line).to_owned(),
        }));
    }
}

fn line_number(index: usize) -> u32 {
    u32::try_from(index + 1).unwrap_or(u32::MAX)
}

fn start(range: &str, mark: char) -> Option<u32> {
    range.strip_prefix(mark)?.split(',').next()?.parse().ok()
}

/// Whether every wanted change is part of `actual`. Touching the same file is
/// not enough, and no wanted change is no evidence.
pub(crate) fn contains(actual: &Blocks, wanted: &Blocks) -> bool {
    !wanted.is_empty()
        && wanted.iter().all(|block| {
            actual
                .iter()
                .any(|candidate| candidate.windows(block.len()).any(|part| part == block))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(count: usize) -> String {
        (1..=count).fold(String::new(), |mut text, line| {
            let _ = writeln!(text, "line {line}");
            text
        })
    }

    #[test]
    fn a_whole_file_change_keeps_its_place_and_reads_back() {
        let old = numbered(40);
        let new = old
            .replace("line 5\n", "five\n")
            .replace("line 30\n", "")
            .replace('\n', "\r\n");
        let patch = Patch::whole(&old, &new);
        assert_eq!(patch.counts(), (1, 2));
        let text = patch.text();
        assert!(text.starts_with("@@ -1,9 +1,9 @@\n line 1\n"), "{text}");
        assert!(text.contains("@@ -26,9 +26,8 @@\n line 26\n"), "{text}");
        assert_eq!(Patch::parse(&text).unwrap(), patch);
        let (diff, sections, pages) = patch.page(0, true).unwrap();
        assert_eq!((diff.hunks.unwrap().len(), pages), (2, 1));
        assert_eq!(
            sections,
            [
                EditSection {
                    old: 0,
                    new: 0,
                    old_start: 1,
                    new_start: 1
                },
                EditSection {
                    old: 9,
                    new: 9,
                    old_start: 26,
                    new_start: 26
                },
            ]
        );
        assert!(patch.page(0, false).unwrap().1.is_empty());
    }

    #[test]
    fn a_long_change_is_read_page_by_page_without_losing_a_line() {
        let patch = Patch::whole("", &numbered(450));
        let mut text = String::new();
        for page in 0..3 {
            let (diff, sections, pages) = patch.page(page, true).unwrap();
            assert_eq!(pages, 3);
            assert_eq!(
                sections[0].new_start as usize,
                page * EDIT_DIFF_PAGE_ROWS + 1
            );
            let DiffSide::Text { text: lines } = diff.new else {
                panic!("a readable page");
            };
            text.push_str(&lines);
        }
        assert_eq!(text, numbered(450));
        assert!(patch.page(3, true).is_none());
        // One line beyond any side stays unavailable, the others readable.
        let long = format!("first\n{}\nlast\n", "x".repeat(MAX_DIFF_SIDE_BYTES));
        let patch = Patch::whole("", &long);
        assert_eq!(patch.counts(), (3, 0));
        let sides: Vec<_> = (0..3)
            .map(|page| patch.page(page, true).unwrap().0)
            .collect();
        assert_eq!(sides[1].new, DiffSide::TooLarge);
        assert!(sides[1].hunks.is_none() && sides[2].hunks.is_some());
    }

    #[test]
    fn a_change_is_found_by_its_lines_and_not_by_its_file() {
        let file = numbered(20);
        let actual = Patch::whole(&file, &file.replace("line 9\n", "nine\n")).blocks();
        let wanted = |old, new| Patch::fragment(old, new).blocks();
        assert!(contains(&actual, &wanted("line 9", "nine")));
        assert!(contains(
            &actual,
            &wanted("line 8\nline 9\n", "line 8\nnine\n")
        ));
        assert!(!contains(&actual, &wanted("line 9", "neun")));
        assert!(!contains(&actual, &Blocks::new()));
    }
}
