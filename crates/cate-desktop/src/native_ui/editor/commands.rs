//! Monaco's editing commands as functions from a text and its carets to
//! edits and new carets. Nothing here knows the view, so every command works
//! for any number of carets and is tested without a window.

use super::{
    indentation::Indentation,
    language::{BRACKETS, Language, open_tag},
};
use gpui_kit::component::input::{Rope, RopeExt, SyntaxContext};
use std::ops::{Range, RangeInclusive};

/// How far a bracket's partner is looked for.
const BRACKET_SEARCH_BYTES: usize = 500_000;
/// Monaco's `editor.wordSeparators`.
const WORD_SEPARATORS: &str = "`~!@#$%^&*()-=+[{]}\\|;:'\",.<>/?";

/// One selection; `head` is where the caret is. Offsets are UTF-8 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Caret {
    pub anchor: usize,
    pub head: usize,
}

impl Caret {
    pub fn at(offset: usize) -> Self {
        Self {
            anchor: offset,
            head: offset,
        }
    }

    pub fn over(range: Range<usize>) -> Self {
        Self {
            anchor: range.start,
            head: range.end,
        }
    }

    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn is_empty(self) -> bool {
        self.anchor == self.head
    }

    fn map(self, map: impl Fn(usize) -> usize) -> Self {
        Self {
            anchor: map(self.anchor),
            head: map(self.head),
        }
    }
}

/// Disjoint edits in the old text, in order, and the carets in the new text.
/// The first caret is the main one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Change {
    pub edits: Vec<(Range<usize>, String)>,
    pub carets: Vec<Caret>,
}

impl Change {
    /// The edits with those that touch made one: edits at the same place have
    /// no order of their own.
    pub fn merged_edits(&self) -> Vec<(Range<usize>, String)> {
        let mut merged: Vec<(Range<usize>, String)> = Vec::with_capacity(self.edits.len());
        for (range, text) in &self.edits {
            match merged.last_mut() {
                Some((last, before)) if last.end == range.start => {
                    last.end = range.end;
                    before.push_str(text);
                }
                _ => merged.push((range.clone(), text.clone())),
            }
        }
        merged
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Comment {
    Toggle,
    Add,
    Remove,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Up,
    Down,
}

pub(super) struct Document<'a> {
    pub text: &'a Rope,
    pub language: &'static Language,
    pub indentation: Indentation,
}

/// Where `offset` is after `edits`. Text inserted exactly there goes before
/// it with `behind`.
pub(super) fn shifted(edits: &[(Range<usize>, String)], offset: usize, behind: bool) -> usize {
    let mut moved = 0isize;
    for (range, text) in edits {
        if range.start > offset || range.start == offset && (!range.is_empty() || !behind) {
            break;
        }
        if range.end > offset {
            // Inside replaced text.
            let inside = (offset - range.start).min(text.len());
            let mut inside = range.start.saturating_add_signed(moved) + inside;
            let start = range.start.saturating_add_signed(moved);
            while !text.is_char_boundary(inside - start) {
                inside -= 1;
            }
            return inside;
        }
        moved += text.len() as isize - range.len() as isize;
    }
    offset.saturating_add_signed(moved)
}

/// The edits with every caret kept on its own text: a caret where text is
/// inserted moves behind it, a selection does not take it in.
fn tracked(edits: Vec<(Range<usize>, String)>, carets: &[Caret]) -> Change {
    let carets = carets
        .iter()
        .map(|caret| {
            let range = caret.range();
            caret.map(|offset| {
                shifted(&edits, offset, caret.is_empty() || offset == range.start)
            })
        })
        .collect();
    Change { edits, carets }
}

fn is_word(character: char) -> bool {
    !character.is_whitespace() && !WORD_SEPARATORS.contains(character)
}

fn leading_whitespace(line: &str) -> &str {
    &line[..line
        .find(|character| character != ' ' && character != '\t')
        .unwrap_or(line.len())]
}

impl Document<'_> {
    fn last_row(&self) -> usize {
        self.text.lines_len() - 1
    }

    fn row(&self, offset: usize) -> usize {
        self.text.offset_to_point(offset).row
    }

    fn line_start(&self, row: usize) -> usize {
        self.text.line_start_offset(row)
    }

    /// Before the line break, whichever it is.
    fn line_end(&self, row: usize) -> usize {
        self.line_start(row) + self.line(row).len()
    }

    /// A line without its line break.
    fn line(&self, row: usize) -> String {
        let mut line = self.text.slice_line(row).to_string();
        if line.ends_with('\r') {
            line.pop();
        }
        line
    }

    /// The line break of this file.
    pub fn line_break(&self) -> &'static str {
        if self.text.lines_len() > 1 && self.text.slice_line(0).to_string().ends_with('\r') {
            "\r\n"
        } else {
            "\n"
        }
    }

    /// The lines of a selection. One that ends before a line's first
    /// character does not include that line.
    fn rows(&self, caret: Caret) -> RangeInclusive<usize> {
        let range = caret.range();
        let (first, last) = (self.row(range.start), self.row(range.end));
        if last > first && range.end == self.line_start(last) {
            first..=last - 1
        } else {
            first..=last
        }
    }

    /// The carets' lines from top to bottom. Blocks that share a line are one,
    /// with `touching` also those that follow each other.
    fn blocks(&self, carets: &[Caret], touching: bool) -> Vec<RangeInclusive<usize>> {
        let mut rows: Vec<_> = carets.iter().map(|caret| self.rows(*caret)).collect();
        rows.sort_by_key(|rows| *rows.start());
        let mut blocks: Vec<RangeInclusive<usize>> = Vec::new();
        for rows in rows {
            match blocks.last_mut() {
                Some(last) if *rows.start() <= last.end() + usize::from(touching) => {
                    *last = *last.start()..=*last.end().max(rows.end());
                }
                _ => blocks.push(rows),
            }
        }
        blocks
    }

    /// The offset `characters` into a line, or its end.
    fn column(&self, row: usize, characters: usize) -> usize {
        let line = self.line(row);
        self.line_start(row)
            + line
                .char_indices()
                .nth(characters)
                .map_or(line.len(), |(index, _)| index)
    }

    fn characters_before(&self, offset: usize) -> usize {
        self.text
            .slice(self.line_start(self.row(offset))..offset)
            .chars()
            .count()
    }

    // Comments

    pub fn line_comment(&self, carets: &[Caret], comment: Comment) -> Option<Change> {
        let mut edits = Vec::new();
        for rows in self.blocks(carets, false) {
            match self.language.line_comment {
                Some(token) => self.comment_rows(rows, token, comment, &mut edits),
                None => {
                    let caret = carets.iter().find(|caret| self.rows(**caret) == rows);
                    self.comment_rows_as_block(
                        rows,
                        caret.copied(),
                        self.language.block_comment?,
                        comment,
                        &mut edits,
                    );
                }
            }
        }
        (!edits.is_empty()).then(|| tracked(edits, carets))
    }

    fn comment_rows(
        &self,
        rows: RangeInclusive<usize>,
        token: &str,
        comment: Comment,
        edits: &mut Vec<(Range<usize>, String)>,
    ) {
        let lines: Vec<(usize, String)> = rows.map(|row| (row, self.line(row))).collect();
        let content = |line: &str| leading_whitespace(line).len();
        let commented = |line: &str| {
            line.get(content(line)..content(line) + token.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(token))
        };
        let only_blank = lines.iter().all(|(_, line)| line.trim().is_empty());
        let remove = match comment {
            Comment::Toggle => {
                !only_blank
                    && lines
                        .iter()
                        .all(|(_, line)| line.trim().is_empty() || commented(line))
            }
            Comment::Add => false,
            Comment::Remove => true,
        };
        if remove {
            for (row, line) in lines.iter().filter(|(_, line)| commented(line)) {
                let start = content(line);
                let mut end = start + token.len();
                if line[end..].starts_with(' ') {
                    end += 1;
                }
                let base = self.line_start(*row);
                edits.push((base + start..base + end, String::new()));
            }
            return;
        }
        let lines: Vec<_> = lines
            .into_iter()
            .filter(|(_, line)| only_blank || !line.trim().is_empty())
            .collect();
        let size = self.indentation.size;
        let column = lines
            .iter()
            .map(|(_, line)| self.indentation.width(leading_whitespace(line)))
            .min()
            .unwrap_or(0)
            / size
            * size;
        for (row, line) in lines {
            // Where the common column is; before a tab that jumps over it.
            let mut width = 0;
            let mut at = 0;
            for character in leading_whitespace(&line).chars() {
                if width >= column {
                    break;
                }
                width = match character {
                    '\t' => self.indentation.next_stop(width),
                    _ => width + 1,
                };
                if width > column {
                    break;
                }
                at += 1;
            }
            let at = self.line_start(row) + at;
            edits.push((at..at, format!("{token} ")));
        }
    }

    /// Languages without a line comment wrap the lines in a block comment.
    fn comment_rows_as_block(
        &self,
        rows: RangeInclusive<usize>,
        caret: Option<Caret>,
        (open, close): (&str, &str),
        comment: Comment,
        edits: &mut Vec<(Range<usize>, String)>,
    ) {
        let (first, last) = (*rows.start(), *rows.end());
        let (first_line, last_line) = (self.line(first), self.line(last));
        let (first_start, last_start) = (self.line_start(first), self.line_start(last));
        let content = leading_whitespace(&first_line).len();
        // The comment around the caret, else the one that spans the lines.
        let found = caret
            .filter(|caret| first == last && caret.is_empty())
            .and_then(|caret| {
                let at = caret.head - first_start;
                let start = first_line[..at].rfind(open).or_else(|| {
                    first_line[at.min(first_line.len())..]
                        .find(open)
                        .map(|index| at + index)
                })?;
                let end = first_line[start + open.len()..].find(close)? + start + open.len();
                Some((start, end))
            })
            .or_else(|| {
                let start = first_line[content..].starts_with(open).then_some(content)?;
                let end = last_line.trim_end().strip_suffix(close)?.len();
                (first < last || end >= start + open.len()).then_some((start, end))
            });
        match found {
            Some((start, end)) if comment != Comment::Add => {
                let mut inner_start = start + open.len();
                if first_line[inner_start..].starts_with(' ') {
                    inner_start += 1;
                }
                let mut inner_end = end;
                if last_line[..end].ends_with(' ') && (first < last || end > inner_start) {
                    inner_end -= 1;
                }
                edits.push((
                    first_start + start..first_start + inner_start,
                    String::new(),
                ));
                edits.push((
                    last_start + inner_end..last_start + end + close.len(),
                    String::new(),
                ));
            }
            _ if comment != Comment::Remove => {
                let (start, end) = (first_start + content, last_start + last_line.len());
                if start == end {
                    edits.push((start..start, format!("{open}  {close}")));
                } else {
                    edits.push((start..start, format!("{open} ")));
                    edits.push((end..end, format!(" {close}")));
                }
            }
            _ => {}
        }
    }

    pub fn block_comment(&self, carets: &[Caret]) -> Option<Change> {
        let (open, close) = self.language.block_comment?;
        let mut sorted: Vec<(usize, Range<usize>)> =
            carets.iter().map(|caret| caret.range()).enumerate().collect();
        sorted.sort_by_key(|(_, range)| range.start);
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        // The caret goes between the tokens of an empty comment.
        let mut between = Vec::new();
        for (index, range) in sorted {
            let (first, last) = (self.row(range.start), self.row(range.end));
            let before = self
                .text
                .slice(self.line_start(first)..range.start)
                .to_string();
            let after = self.text.slice(range.end..self.line_end(last)).to_string();
            let inside = self.text.slice(range.clone()).to_string();
            let (outer_before, outer_after) = (before.trim_end(), after.trim_start());
            let around = outer_before.ends_with(open) && outer_after.starts_with(close)
                || range.is_empty()
                    && before.rfind(open).is_some_and(|start| {
                        !before[start..].contains(close) && after.contains(close)
                    });
            let last_end = edits.last().map_or(0, |(range, _)| range.end);
            if range.start < last_end {
                continue;
            }
            if around {
                let start = before.rfind(open).expect("checked above");
                let mut start_end = start + open.len();
                if before[start_end..].starts_with(' ') {
                    start_end += 1;
                }
                let end = after.find(close).expect("checked above");
                let mut end_start = end;
                if after[..end].ends_with(' ') {
                    end_start -= 1;
                }
                let base = range.start - before.len();
                edits.push((base + start..base + start_end, String::new()));
                edits.push((
                    range.end + end_start..range.end + end + close.len(),
                    String::new(),
                ));
            } else if inside.len() >= open.len() + close.len()
                && inside.starts_with(open)
                && inside.ends_with(close)
                && !inside[open.len()..inside.len() - close.len()].contains(close)
            {
                let body = &inside[open.len()..inside.len() - close.len()];
                let start = open.len() + usize::from(body.starts_with(' '));
                let end = close.len() + usize::from(body.len() > 1 && body.ends_with(' '));
                edits.push((range.start..range.start + start, String::new()));
                edits.push((range.end - end..range.end, String::new()));
            } else if range.is_empty() {
                edits.push((range.clone(), format!("{open}  {close}")));
                between.push(index);
            } else {
                edits.push((range.start..range.start, format!("{open} ")));
                edits.push((range.end..range.end, format!(" {close}")));
            }
        }
        let mut change = tracked(edits, carets);
        for index in between {
            let inside = change.carets[index].head - close.len() - 1;
            change.carets[index] = Caret::at(inside);
        }
        Some(change)
    }

    // Indentation

    /// Command-] and Command-[, and Tab over lines.
    pub fn shift(&self, carets: &[Caret], outward: bool) -> Option<Change> {
        let mut edits = Vec::new();
        for rows in self.blocks(carets, false) {
            let single = rows.start() == rows.end();
            for row in rows {
                let line = self.line(row);
                let indent = leading_whitespace(&line);
                if line.is_empty() && (outward || !single) {
                    continue;
                }
                let width = self.indentation.width(indent);
                let wanted = self.indentation.text(if outward {
                    self.indentation.previous_stop(width)
                } else {
                    self.indentation.next_stop(width)
                });
                if wanted != indent {
                    let start = self.line_start(row);
                    // Only what differs, so that carets stay on their text.
                    if let Some(added) = wanted.strip_prefix(indent) {
                        let end = start + indent.len();
                        edits.push((end..end, added.to_owned()));
                    } else if indent.starts_with(&wanted) {
                        edits.push((start + wanted.len()..start + indent.len(), String::new()));
                    } else {
                        edits.push((start..start + indent.len(), wanted));
                    }
                }
            }
        }
        if edits.is_empty() {
            return None;
        }
        let carets = carets
            .iter()
            .map(|caret| {
                // A selection from the line's first column keeps it.
                let range = caret.range();
                let at_line_start = range.start == self.line_start(self.row(range.start));
                caret.map(|offset| {
                    let behind = caret.is_empty()
                        || offset == range.start && !at_line_start
                        // The end of an indented empty line.
                        || offset == range.end && offset > range.start
                            && offset != self.line_start(self.row(offset));
                    shifted(&edits, offset, behind)
                })
            })
            .collect();
        Some(Change { edits, carets })
    }

    pub fn tab(&self, carets: &[Caret]) -> Option<Change> {
        let whole_lines = |caret: &Caret| {
            let range = caret.range();
            let rows = self.row(range.start)..=self.row(range.end);
            !caret.is_empty()
                && (rows.start() != rows.end()
                    || range.start == self.line_start(*rows.start())
                        && range.end == self.line_end(*rows.start()))
        };
        if carets.iter().any(whole_lines) {
            return self.shift(carets, false);
        }
        self.replace_each(carets, |range| {
            let row = self.row(range.start);
            let line = self.line(row);
            let start = self.line_start(row);
            // On a blank line the first Tab goes where the text belongs.
            if range.is_empty() && line.trim().is_empty() {
                let wanted = self.indent_below(row);
                if !line.starts_with(&wanted) {
                    let width = wanted.len();
                    return (start..start + line.len(), wanted, width);
                }
            }
            let text = if self.indentation.tabs {
                "\t".to_owned()
            } else {
                let column = self.indentation.width(&line[..range.start - start]);
                " ".repeat(self.indentation.next_stop(column) - column)
            };
            let width = text.len();
            (range, text, width)
        })
    }

    /// The indentation of a line that follows the text above `row`.
    fn indent_below(&self, row: usize) -> String {
        (0..row)
            .rev()
            .map(|row| self.line(row))
            .find(|line| !line.trim().is_empty())
            .map_or_else(String::new, |line| self.indent_after(&line))
    }

    fn indent_after(&self, line: &str) -> String {
        let width = self.indentation.width(leading_whitespace(line));
        self.indentation.text(if self.language.opens_block(line) {
            self.indentation.next_stop(width)
        } else {
            width
        })
    }

    /// Replaces each selection; `replace` gives the replaced range, the text
    /// and the caret within it.
    fn replace_each(
        &self,
        carets: &[Caret],
        replace: impl Fn(Range<usize>) -> (Range<usize>, String, usize),
    ) -> Option<Change> {
        let mut order: Vec<usize> = (0..carets.len()).collect();
        order.sort_by_key(|index| carets[*index].range().start);
        let mut edits: Vec<(Range<usize>, String)> = Vec::with_capacity(carets.len());
        let mut placed = vec![None; carets.len()];
        let mut moved = 0isize;
        for index in order {
            let (range, text, caret) = replace(carets[index].range());
            if edits.last().is_some_and(|(last, _)| last.end > range.start) {
                // Two carets in one replaced piece become one.
                continue;
            }
            placed[index] = Some(Caret::at(range.start.saturating_add_signed(moved) + caret));
            moved += text.len() as isize - range.len() as isize;
            edits.push((range, text));
        }
        let carets: Vec<Caret> = placed.into_iter().flatten().collect();
        (!edits.is_empty()).then_some(Change { edits, carets })
    }

    /// Enter. `unused` are carets whose line holds only the whitespace that
    /// the last Enter made; a second Enter does not leave it behind.
    pub fn enter(&self, carets: &[Caret], unused: &[usize]) -> Option<Change> {
        let line_break = self.line_break();
        self.replace_each(carets, |range| {
            let row = self.row(range.start);
            let line = self.line(row);
            let start = self.line_start(row);
            let before = &line[..range.start - start];
            let last_row = self.row(range.end);
            let after = self
                .text
                .slice(range.end..self.line_end(last_row))
                .to_string();
            let indent = leading_whitespace(before);
            if range.is_empty()
                && unused.contains(&range.start)
                && before.len() == indent.len()
                && after.is_empty()
            {
                let text = format!("{line_break}{before}");
                let caret = text.len();
                return (start..range.end, text, caret);
            }
            let (text, caret) = self.line_break_between(before, &after, line_break);
            (range, text, caret)
        })
    }

    fn line_break_between(
        &self,
        before: &str,
        after: &str,
        line_break: &str,
    ) -> (String, usize) {
        let indent = leading_whitespace(before);
        let normal = self.indentation.text(self.indentation.width(indent));
        if self.language.doc_comments
            && let Some((text, closed)) = doc_comment_line(before, after)
        {
            let first = format!("{line_break}{indent}{text}");
            let caret = first.len();
            let rest = if closed {
                format!("{line_break}{indent} ")
            } else {
                String::new()
            };
            return (first + &rest, caret);
        }
        let deeper = self.indent_after(before);
        let opened = before.trim_end().chars().next_back();
        let closed = after.trim_start();
        let between = BRACKETS.iter().any(|(open, close)| {
            opened == Some(*open) && closed.starts_with(*close)
        }) || self.language.opens_block("<a>")
            && open_tag(before).is_some_and(|name| {
                closed
                    .strip_prefix("</")
                    .is_some_and(|rest| rest.starts_with(name))
            });
        let first = format!("{line_break}{deeper}");
        let caret = first.len();
        if between {
            (format!("{first}{line_break}{normal}"), caret)
        } else {
            (first, caret)
        }
    }

    /// Command-Enter below the line, Shift-Command-Enter above it.
    pub fn insert_line(&self, carets: &[Caret], direction: Direction) -> Option<Change> {
        let line_break = self.line_break();
        let heads: Vec<Caret> = {
            let mut rows = Vec::new();
            for caret in carets {
                let row = self.row(caret.head);
                if !rows.contains(&row) {
                    rows.push(row);
                }
            }
            rows.into_iter()
                .map(|row| Caret::at(self.line_start(row)))
                .collect()
        };
        self.replace_each(&heads, |range| {
            let row = self.row(range.start);
            if direction == Direction::Up && row == 0 {
                return (0..0, line_break.to_owned(), 0);
            }
            let above = if direction == Direction::Up {
                row - 1
            } else {
                row
            };
            let end = self.line_end(above);
            let (text, caret) = self.line_break_between(&self.line(above), "", line_break);
            (end..end, text, caret)
        })
    }

    // Lines

    pub fn move_lines(&self, carets: &[Caret], direction: Direction) -> Option<Change> {
        let line_break = self.line_break();
        let mut edits = Vec::new();
        let mut moved = carets.to_vec();
        for rows in self.blocks(carets, true) {
            let (first, last) = (*rows.start(), *rows.end());
            let shift = match direction {
                Direction::Down if last < self.last_row() => {
                    let line = self.line(last + 1);
                    let start = self.line_start(first);
                    edits.push((start..start, format!("{line}{line_break}")));
                    edits.push((self.line_end(last)..self.line_end(last + 1), String::new()));
                    (line.len() + line_break.len()) as isize
                }
                Direction::Up if first > 0 => {
                    let line = self.line(first - 1);
                    let end = self.line_end(last);
                    edits.push((
                        self.line_start(first - 1)..self.line_start(first),
                        String::new(),
                    ));
                    edits.push((end..end, format!("{line_break}{line}")));
                    -((self.line_start(first) - self.line_start(first - 1)) as isize)
                }
                _ => continue,
            };
            for (caret, moved) in carets.iter().zip(&mut moved) {
                if rows.contains(self.rows(*caret).start()) {
                    let length = self.text.len();
                    *moved =
                        caret.map(|offset| offset.saturating_add_signed(shift).min(length));
                }
            }
        }
        (!edits.is_empty()).then_some(Change {
            edits,
            carets: moved,
        })
    }

    pub fn copy_lines(&self, carets: &[Caret], direction: Direction) -> Option<Change> {
        let line_break = self.line_break();
        let mut edits = Vec::new();
        for rows in self.blocks(carets, false) {
            let (start, end) = (self.line_start(*rows.start()), self.line_end(*rows.end()));
            let text = self.text.slice(start..end).to_string();
            match direction {
                Direction::Down => edits.push((start..start, text + line_break)),
                Direction::Up => edits.push((end..end, format!("{line_break}{text}"))),
            }
        }
        let carets = carets
            .iter()
            .map(|caret| {
                let rows = self.rows(*caret);
                caret.map(|offset| {
                    // Each caret stays in the copy that its block has in the
                    // direction of the copy.
                    let within = offset.min(self.line_end(*rows.end()));
                    let after = offset - within;
                    shifted(&edits, within, direction == Direction::Down) + after
                })
            })
            .collect();
        Some(Change { edits, carets })
    }

    pub fn delete_lines(&self, carets: &[Caret]) -> Option<Change> {
        if self.text.len() == 0 {
            return None;
        }
        let mut edits = Vec::new();
        let mut columns = Vec::new();
        for rows in self.blocks(carets, true) {
            let (first, last) = (*rows.start(), *rows.end());
            let caret = carets
                .iter()
                .find(|caret| rows.contains(self.rows(**caret).start()))
                .expect("a block comes from a caret");
            let characters = self.characters_before(caret.head);
            let (range, row) = if last < self.last_row() {
                (
                    self.line_start(first)..self.line_start(last + 1),
                    Some(last + 1),
                )
            } else if first > 0 {
                (
                    self.line_end(first - 1)..self.line_end(last),
                    Some(first - 1),
                )
            } else {
                (0..self.text.len(), None)
            };
            columns.push(row.map_or(0, |row| self.column(row, characters)));
            edits.push((range, String::new()));
        }
        let carets = columns
            .into_iter()
            .map(|offset| Caret::at(shifted(&edits, offset, true)))
            .collect();
        Some(Change { edits, carets })
    }

    pub fn join_lines(&self, carets: &[Caret]) -> Option<Change> {
        let mut edits = Vec::new();
        let mut joined_at = Vec::new();
        for rows in self.blocks(carets, false) {
            let (first, last) = (*rows.start(), *rows.end());
            let last = last.max(first + 1).min(self.last_row());
            for row in first..last {
                let (line, next) = (self.line(row), self.line(row + 1));
                let content = line.trim_end_matches([' ', '\t']);
                let next_start = leading_whitespace(&next).len();
                let spaced = !content.is_empty() && next_start < next.len();
                let start = self.line_start(row) + content.len();
                // A blank line between two others is inside the last edit.
                let start = edits
                    .last()
                    .map_or(start, |(range, _): &(Range<usize>, String)| {
                        start.max(range.end)
                    });
                let end = self.line_start(row + 1) + next_start;
                edits.push((
                    start..end,
                    if spaced { " ".to_owned() } else { String::new() },
                ));
                joined_at.push((first, start));
            }
        }
        if edits.is_empty() {
            return None;
        }
        let mut change = tracked(edits, carets);
        for (caret, moved) in carets.iter().zip(&mut change.carets) {
            let row = self.row(caret.head);
            if caret.is_empty()
                && let Some((_, at)) = joined_at.iter().find(|(first, _)| *first == row)
            {
                *moved = Caret::at(shifted(&change.edits, *at, false));
            }
        }
        Some(change)
    }

    pub fn trim_trailing_whitespace(&self, carets: &[Caret]) -> Option<Change> {
        let edits: Vec<_> = (0..=self.last_row())
            .filter_map(|row| {
                let line = self.line(row);
                let kept = line.trim_end_matches([' ', '\t']).len();
                let start = self.line_start(row);
                (kept < line.len())
                    .then(|| (start + kept..start + line.len(), String::new()))
            })
            .collect();
        (!edits.is_empty()).then(|| tracked(edits, carets))
    }

    /// Control-T: swaps the characters around the caret.
    pub fn transpose(&self, carets: &[Caret]) -> Option<Change> {
        let boundary = |offset: usize, back: bool| {
            let row = self.row(offset);
            if back {
                let start = self.line_start(row);
                if offset == start {
                    return (row > 0).then(|| self.line_end(row - 1));
                }
                let mut at = offset;
                while at > start {
                    at -= 1;
                    if self.grapheme_boundary(row, at) {
                        break;
                    }
                }
                Some(at)
            } else {
                let end = self.line_end(row);
                let mut at = offset;
                while at < end {
                    at += 1;
                    if self.grapheme_boundary(row, at) {
                        break;
                    }
                }
                (at > offset).then_some(at)
            }
        };
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        let mut sorted: Vec<_> = carets.iter().filter(|caret| caret.is_empty()).collect();
        sorted.sort_by_key(|caret| caret.head);
        for caret in sorted {
            let end = boundary(caret.head, false).unwrap_or(caret.head);
            let Some(middle) = boundary(end, true) else {
                continue;
            };
            let Some(begin) = boundary(middle, true) else {
                continue;
            };
            if edits.last().is_some_and(|(range, _)| range.end > begin) {
                continue;
            }
            let swapped = format!(
                "{}{}",
                self.text.slice(middle..end),
                self.text.slice(begin..middle)
            );
            edits.push((begin..end, swapped));
        }
        if edits.is_empty() {
            return None;
        }
        let carets = carets
            .iter()
            .map(|caret| {
                let edit = edits
                    .iter()
                    .find(|(range, _)| range.contains(&caret.head) || range.end == caret.head);
                match edit {
                    // The swapped pair is as long as before.
                    Some((range, _)) if caret.is_empty() => Caret::at(range.end),
                    _ => *caret,
                }
            })
            .collect();
        Some(Change { edits, carets })
    }

    /// Whether a caret can be at `offset`: not inside a character that is
    /// written with several code points.
    fn grapheme_boundary(&self, row: usize, offset: usize) -> bool {
        if !self.text.is_char_boundary(offset) {
            return false;
        }
        let start = self.line_start(row);
        let line = self.line(row);
        let at = offset - start;
        at == 0 || at >= line.len() || {
            let next = line[at..].chars().next();
            let previous = line[..at].chars().next_back();
            // Marks, joiners, variation selectors and skin tones belong to
            // the character before them.
            !next.is_some_and(joins_previous) && previous != Some('\u{200d}')
        }
    }

    // Typing

    /// What typing one character does beyond inserting it. `None` leaves it
    /// to the text component, which closes brackets at a single caret.
    pub fn typed(
        &self,
        carets: &[Caret],
        text: &str,
        context: impl Fn(usize) -> SyntaxContext,
    ) -> Option<Change> {
        let mut characters = text.chars();
        let (Some(typed), None) = (characters.next(), characters.next()) else {
            return None;
        };
        if carets.iter().all(|caret| !caret.is_empty()) {
            let close = self.language.surrounding(typed)?;
            let blank = carets.iter().any(|caret| {
                let selected = self.text.slice(caret.range()).to_string();
                selected.trim().is_empty()
                    || matches!(typed, '"' | '\'' | '`') && matches!(&*selected, "\"" | "'" | "`")
            });
            if blank {
                return None;
            }
            let mut edits: Vec<_> = carets
                .iter()
                .flat_map(|caret| {
                    let range = caret.range();
                    [
                        (range.start..range.start, typed.to_string()),
                        (range.end..range.end, close.to_string()),
                    ]
                })
                .collect();
            edits.sort_by_key(|(range, _)| range.start);
            return Some(tracked(edits, carets));
        }
        if carets.iter().any(|caret| !caret.is_empty()) {
            return None;
        }
        let next = |offset: usize| self.text.chars_at(offset).next();
        if let Some((open, _)) = BRACKETS.iter().find(|(_, close)| *close == typed) {
            if let [caret] = carets {
                return self.close_block(caret.head, *open, typed, context);
            }
            // Over the closing bracket at every caret.
            if carets.iter().all(|caret| next(caret.head) == Some(typed)) {
                return Some(Change {
                    edits: Vec::new(),
                    carets: carets
                        .iter()
                        .map(|caret| Caret::at(caret.head + typed.len_utf8()))
                        .collect(),
                });
            }
            return None;
        }
        if carets.len() < 2 {
            return None;
        }
        let close = carets
            .iter()
            .map(|caret| {
                let quote = matches!(typed, '"' | '\'' | '`');
                let follows = next(caret.head).is_none_or(|character| {
                    character.is_whitespace() || ";:.,=}])>".contains(character)
                });
                let word = self
                    .text
                    .chars_at(caret.head)
                    .reversed()
                    .next()
                    .is_some_and(is_word);
                self.language
                    .closing(typed, context(caret.head))
                    .filter(|_| follows && !(quote && word))
            })
            .collect::<Option<Vec<_>>>()?
            .first()
            .copied()?;
        self.replace_each(carets, |range| {
            (range, format!("{typed}{close}"), typed.len_utf8())
        })
    }

    /// A closing bracket that begins a line goes under its opening one.
    fn close_block(
        &self,
        offset: usize,
        open: char,
        close: char,
        context: impl Fn(usize) -> SyntaxContext,
    ) -> Option<Change> {
        let row = self.row(offset);
        let start = self.line_start(row);
        let line = self.line(row);
        let before = &line[..offset - start];
        if before.is_empty()
            || leading_whitespace(before).len() != before.len()
            || line[before.len()..].starts_with(close)
            || context(offset) != SyntaxContext::Code
        {
            return None;
        }
        let opening = self.partner_before(offset, open, close, &context)?;
        let opening = self.line(self.row(opening));
        let indent = leading_whitespace(&opening);
        if indent == before {
            return None;
        }
        let text = format!("{indent}{close}");
        let caret = start + text.len();
        Some(Change {
            edits: vec![(start..offset, text)],
            carets: vec![Caret::at(caret)],
        })
    }

    /// Backspace between an empty pair at several carets, or back to the
    /// last tab stop in the indentation. `None` deletes one character.
    pub fn backspace(&self, carets: &[Caret]) -> Option<Change> {
        if carets.iter().any(|caret| !caret.is_empty()) {
            return None;
        }
        let pair = |offset: usize| {
            let before = self.text.chars_at(offset).reversed().next()?;
            let after = self.text.chars_at(offset).next()?;
            let close = self.language.closing(before, SyntaxContext::Code)?;
            close.chars().eq([after]).then_some(
                offset - before.len_utf8()..offset + after.len_utf8(),
            )
        };
        if carets.len() > 1 && carets.iter().all(|caret| pair(caret.head).is_some()) {
            return self.replace_each(carets, |range| {
                (pair(range.start).expect("checked above"), String::new(), 0)
            });
        }
        let stop = |offset: usize| {
            let row = self.row(offset);
            let start = self.line_start(row);
            let before = self.text.slice(start..offset).to_string();
            if self.indentation.tabs
                || before.is_empty()
                || !before.chars().all(|character| character == ' ')
            {
                return None;
            }
            Some(start + self.indentation.previous_stop(before.len())..offset)
        };
        if carets.iter().all(|caret| stop(caret.head).is_some()) {
            return self.replace_each(carets, |range| {
                (stop(range.start).expect("checked above"), String::new(), 0)
            });
        }
        None
    }

    // Clipboard

    /// The lines that Copy takes without a selection.
    pub fn lines_text(&self, carets: &[Caret]) -> String {
        self.blocks(carets, false)
            .into_iter()
            .flatten()
            .map(|row| self.line(row) + self.line_break())
            .collect()
    }

    /// Cut without a selection takes the lines and keeps the column.
    pub fn cut_lines(&self, carets: &[Caret]) -> Option<Change> {
        self.delete_lines(carets)
    }

    /// `lines`: copied without a selection, so it goes above the caret's line.
    pub fn paste(&self, carets: &[Caret], text: &str, lines: bool) -> Option<Change> {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if text.is_empty() {
            return None;
        }
        let line_break = self.line_break();
        let in_file = |text: &str| {
            if line_break == "\n" {
                text.to_owned()
            } else {
                text.replace('\n', line_break)
            }
        };
        if lines && carets.iter().all(|caret| caret.is_empty()) {
            let text = in_file(&text);
            let mut edits: Vec<_> = self
                .blocks(carets, false)
                .into_iter()
                .map(|rows| {
                    let start = self.line_start(*rows.start());
                    (start..start, text.clone())
                })
                .collect();
            edits.dedup_by(|a, b| a.0 == b.0);
            return Some(tracked(edits, carets));
        }
        // One line per caret when there are as many.
        let pieces: Vec<&str> = text.strip_suffix('\n').unwrap_or(&text).split('\n').collect();
        if carets.len() > 1 && pieces.len() == carets.len() {
            let mut starts: Vec<usize> = carets.iter().map(|caret| caret.range().start).collect();
            starts.sort_unstable();
            return self.replace_each(carets, |range| {
                let index = starts
                    .iter()
                    .position(|start| *start == range.start)
                    .expect("every caret has its line");
                (range, pieces[index].to_owned(), pieces[index].len())
            });
        }
        let text = in_file(&text);
        self.replace_each(carets, |range| (range, text.clone(), text.len()))
    }

    // Selections

    pub fn select_lines(&self, carets: &[Caret]) -> Vec<Caret> {
        carets
            .iter()
            .map(|caret| {
                let range = caret.range();
                let start = self.line_start(self.row(range.start));
                let last = self.row(range.end);
                Caret::over(
                    start..if last < self.last_row() {
                        self.line_start(last + 1)
                    } else {
                        self.text.len()
                    },
                )
            })
            .collect()
    }

    /// Shift-Option-I.
    pub fn carets_at_line_ends(&self, carets: &[Caret]) -> Vec<Caret> {
        let mut ends = Vec::new();
        for caret in carets.iter().filter(|caret| !caret.is_empty()) {
            let range = caret.range();
            let last = self.row(range.end);
            for row in self.row(range.start)..last {
                ends.push(Caret::at(self.line_end(row)));
            }
            if range.end > self.line_start(last) {
                ends.push(Caret::at(range.end));
            }
        }
        ends
    }

    pub fn word_at(&self, offset: usize) -> Option<Range<usize>> {
        let row = self.row(offset);
        let start = self.line_start(row);
        let line = self.line(row);
        let at = (offset - start).min(line.len());
        let from = line[..at]
            .char_indices()
            .rev()
            .take_while(|(_, character)| is_word(*character))
            .last()
            .map_or(at, |(index, _)| index);
        let to = at
            + line[at..]
                .chars()
                .take_while(|character| is_word(*character))
                .map(char::len_utf8)
                .sum::<usize>();
        (from < to).then(|| start + from..start + to)
    }

    /// The next place with the selected text, after `from` and around the
    /// end. `whole` takes only whole words.
    fn find_from(&self, needle: &str, from: usize, whole: bool) -> Option<Range<usize>> {
        let text = self.text.to_string();
        let matches = |range: &Range<usize>| {
            !whole
                || !text[..range.start]
                    .chars()
                    .next_back()
                    .is_some_and(is_word)
                    && !text[range.end..].chars().next().is_some_and(is_word)
        };
        let found = |base: usize, part: &str| {
            part.match_indices(needle)
                .map(|(index, _)| base + index..base + index + needle.len())
                .find(matches)
        };
        found(from, &text[from..]).or_else(|| found(0, &text))
    }

    /// Command-D. `last` is the selection it added before; with `replace` it
    /// moves on instead (Command-K Command-D).
    pub fn next_occurrence(
        &self,
        carets: &[Caret],
        last: Option<Range<usize>>,
        whole: bool,
        replace: bool,
    ) -> Option<(Vec<Caret>, Range<usize>)> {
        let words = |caret: &Caret| {
            if caret.is_empty() {
                self.word_at(caret.head).map_or(*caret, Caret::over)
            } else {
                *caret
            }
        };
        let expanded: Vec<Caret> = carets.iter().map(words).collect();
        if expanded != carets {
            // The first time it selects the word itself.
            let range = expanded[0].range();
            return Some((expanded, range));
        }
        let last = last
            .filter(|last| carets.iter().any(|caret| caret.range() == *last))
            .unwrap_or_else(|| {
                if carets.len() == 1 {
                    carets[0].range()
                } else {
                    carets
                        .iter()
                        .map(|caret| caret.range())
                        .max_by_key(|range| range.start)
                        .expect("there is a caret")
                }
            });
        if last.is_empty() {
            return None;
        }
        let needle = self.text.slice(last.clone()).to_string();
        let next = self.find_from(&needle, last.end, whole)?;
        let mut carets = carets.to_vec();
        if carets.iter().any(|caret| caret.range() == next) {
            return None;
        }
        if replace {
            carets.retain(|caret| caret.range() != last);
        }
        carets.push(Caret::over(next.clone()));
        Some((carets, next))
    }

    /// Shift-Command-L: every place with the selected text.
    pub fn all_occurrences(&self, caret: Caret) -> Option<Vec<Caret>> {
        let whole = caret.is_empty();
        let range = if whole {
            self.word_at(caret.head)?
        } else {
            caret.range()
        };
        let needle = self.text.slice(range.clone()).to_string();
        let mut found = vec![Caret::over(range.clone())];
        let mut from = 0;
        let text = self.text.to_string();
        while let Some(index) = text[from..].find(&needle) {
            let start = from + index;
            let end = start + needle.len();
            let word = !text[..start].chars().next_back().is_some_and(is_word)
                && !text[end..].chars().next().is_some_and(is_word);
            if start != range.start && (!whole || word) && (end <= range.start || start >= range.end)
            {
                found.push(Caret::over(start..end));
            }
            from = end;
        }
        Some(found)
    }

    // Brackets

    /// The pair of the bracket at the caret: the one behind it, else the one
    /// before it.
    pub fn bracket_pair(
        &self,
        offset: usize,
        context: impl Fn(usize) -> SyntaxContext,
    ) -> Option<(Range<usize>, Range<usize>)> {
        let after = self
            .text
            .chars_at(offset)
            .next()
            .map(|character| (offset, character));
        let before = self
            .text
            .chars_at(offset)
            .reversed()
            .next()
            .map(|character| (offset - character.len_utf8(), character));
        [after, before]
            .into_iter()
            .flatten()
            .find_map(|(at, character)| {
                if context(at) != SyntaxContext::Code {
                    return None;
                }
                let (open, close) = *BRACKETS
                    .iter()
                    .find(|(open, close)| *open == character || *close == character)?;
                let (from, to) = if character == open {
                    (at, self.partner_after(at + 1, open, close, &context)?)
                } else {
                    (self.partner_before(at, open, close, &context)?, at)
                };
                Some((from..from + 1, to..to + 1))
            })
    }

    fn partner_after(
        &self,
        offset: usize,
        open: char,
        close: char,
        context: &impl Fn(usize) -> SyntaxContext,
    ) -> Option<usize> {
        let mut depth = 0;
        let mut at = offset;
        for character in self.text.chars_at(offset) {
            if at - offset > BRACKET_SEARCH_BYTES {
                return None;
            }
            if (character == open || character == close) && context(at) == SyntaxContext::Code {
                if character == open {
                    depth += 1;
                } else if depth == 0 {
                    return Some(at);
                } else {
                    depth -= 1;
                }
            }
            at += character.len_utf8();
        }
        None
    }

    fn partner_before(
        &self,
        offset: usize,
        open: char,
        close: char,
        context: &impl Fn(usize) -> SyntaxContext,
    ) -> Option<usize> {
        let mut depth = 0;
        let mut at = offset;
        for character in self.text.chars_at(offset).reversed() {
            at -= character.len_utf8();
            if offset - at > BRACKET_SEARCH_BYTES {
                return None;
            }
            if (character == open || character == close) && context(at) == SyntaxContext::Code {
                if character == close {
                    depth += 1;
                } else if depth == 0 {
                    return Some(at);
                } else {
                    depth -= 1;
                }
            }
        }
        None
    }

    /// Shift-Command-\: to the other bracket, else to the next bracket.
    pub fn other_bracket(
        &self,
        caret: Caret,
        context: impl Fn(usize) -> SyntaxContext,
    ) -> Option<Caret> {
        if let Some((open, close)) = self.bracket_pair(caret.head, &context) {
            let at_open = caret.head == open.start || caret.head == open.end;
            return Some(Caret::at(if at_open { close.start } else { open.start }));
        }
        let mut at = caret.head;
        for character in self.text.chars_at(caret.head) {
            if at - caret.head > BRACKET_SEARCH_BYTES {
                return None;
            }
            let bracket = BRACKETS
                .iter()
                .any(|(open, close)| *open == character || *close == character);
            if bracket && context(at) == SyntaxContext::Code {
                return Some(Caret::at(at));
            }
            at += character.len_utf8();
        }
        None
    }

    /// Control-Shift-Right: the smallest piece that is larger than the
    /// selection.
    pub fn grow_selection(
        &self,
        caret: Caret,
        context: impl Fn(usize) -> SyntaxContext,
    ) -> Option<Caret> {
        let selected = caret.range();
        let mut pieces = Vec::new();
        pieces.extend(self.word_at(selected.start));
        let (first, last) = (self.row(selected.start), self.row(selected.end));
        let indent = leading_whitespace(&self.line(first)).len();
        pieces.push(
            self.line_start(first) + indent
                ..self.line_start(last) + self.line(last).trim_end().len(),
        );
        pieces.push(self.line_start(first)..self.line_end(last));
        pieces.push(0..self.text.len());
        for (open, close) in BRACKETS {
            let start = self.partner_before(selected.start, open, close, &context);
            let end = self.partner_after(selected.end, open, close, &context);
            if let (Some(start), Some(end)) = (start, end) {
                pieces.push(start + 1..end);
                pieces.push(start..end + 1);
            }
        }
        pieces
            .into_iter()
            .filter(|piece| {
                piece.start <= selected.start
                    && piece.end >= selected.end
                    && piece.len() > selected.len()
            })
            .min_by_key(|piece| piece.len())
            .map(Caret::over)
    }
}

/// Code points that continue the character before them.
fn joins_previous(character: char) -> bool {
    matches!(character,
        '\u{300}'..='\u{36f}'
        | '\u{591}'..='\u{5bd}'
        | '\u{610}'..='\u{61a}'
        | '\u{64b}'..='\u{65f}'
        | '\u{93a}'..='\u{94f}'
        | '\u{1ab0}'..='\u{1aff}'
        | '\u{1dc0}'..='\u{1dff}'
        | '\u{200d}'
        | '\u{20d0}'..='\u{20ff}'
        | '\u{fe00}'..='\u{fe0f}'
        | '\u{fe20}'..='\u{fe2f}'
        | '\u{1f3fb}'..='\u{1f3ff}'
        | '\u{e0020}'..='\u{e007f}')
}

/// What Enter puts on the next line of a `/** */` comment, and whether the
/// comment's end goes on a line of its own.
fn doc_comment_line(before: &str, after: &str) -> Option<(&'static str, bool)> {
    let content = before.trim_start_matches([' ', '\t']);
    if let Some(rest) = content.strip_prefix("/**") {
        if rest.starts_with('/') || rest.contains("*/") {
            return None;
        }
        let closed = after.trim() == "*/";
        return Some((" * ", closed));
    }
    let star = content == "*" || content.starts_with("* ");
    (star && before.len() > content.len() && before[..before.len() - content.len()].ends_with(' ')
        && !content.contains("*/"))
    .then_some(("* ", false))
}

#[cfg(test)]
#[path = "commands_tests.rs"]
mod tests;
