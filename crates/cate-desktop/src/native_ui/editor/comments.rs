//! Toggles the comments of the selected lines as Monaco's "Toggle Line
//! Comment" does, for any number of carets.

use super::{indentation::Indentation, language::Language};
use gpui_kit::component::input::{Rope, RopeExt};
use std::ops::{Range, RangeInclusive};

pub(super) type Edits = Vec<(Range<usize>, String)>;

/// The edits in the old text, in order, and the selections in the new one.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Change {
    pub edits: Edits,
    pub selections: Vec<Range<usize>>,
}

struct Document<'a> {
    text: &'a Rope,
    indentation: Indentation,
}

/// `selections` as UTF-8 byte ranges. `None` where the language has no
/// comments.
pub(super) fn toggle_comment(
    text: &Rope,
    language: &'static Language,
    indentation: Indentation,
    selections: &[Range<usize>],
) -> Option<Change> {
    let document = Document { text, indentation };
    let mut edits = Vec::new();
    for rows in document.blocks(selections) {
        match language.line_comment {
            Some(token) => document.comment_rows(rows, token, &mut edits),
            None => {
                let caret = selections
                    .iter()
                    .find(|range| range.is_empty() && document.rows(range) == rows)
                    .map(|range| range.start);
                document.comment_rows_as_block(rows, caret, language.block_comment?, &mut edits);
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    // Every caret stays on its own text: one where text is inserted moves
    // behind it, a selection does not take it in.
    let selections = selections
        .iter()
        .map(|range| {
            let start = shifted(&edits, range.start, true);
            start..shifted(&edits, range.end, range.is_empty()).max(start)
        })
        .collect();
    Some(Change { edits, selections })
}

/// Where `offset` is after `edits`. Text inserted exactly there goes before
/// it with `behind`.
fn shifted(edits: &[(Range<usize>, String)], offset: usize, behind: bool) -> usize {
    let mut moved = 0isize;
    for (range, text) in edits {
        if range.start > offset || range.start == offset && (!range.is_empty() || !behind) {
            break;
        }
        if range.end > offset {
            // Inside a removed comment.
            return range.start.saturating_add_signed(moved);
        }
        moved += text.len() as isize - range.len() as isize;
    }
    offset.saturating_add_signed(moved)
}

fn leading_whitespace(line: &str) -> &str {
    &line[..line
        .find(|character| character != ' ' && character != '\t')
        .unwrap_or(line.len())]
}

impl Document<'_> {
    fn row(&self, offset: usize) -> usize {
        self.text.offset_to_point(offset).row
    }

    fn line_start(&self, row: usize) -> usize {
        self.text.line_start_offset(row)
    }

    /// A line without its line break.
    fn line(&self, row: usize) -> String {
        let mut line = self.text.slice_line(row).to_string();
        if line.ends_with('\r') {
            line.pop();
        }
        line
    }

    /// The lines of a selection. One that ends before a line's first
    /// character does not include that line.
    fn rows(&self, range: &Range<usize>) -> RangeInclusive<usize> {
        let (first, last) = (self.row(range.start), self.row(range.end));
        if last > first && range.end == self.line_start(last) {
            first..=last - 1
        } else {
            first..=last
        }
    }

    /// The selected lines from top to bottom; selections that share a line
    /// are one.
    fn blocks(&self, selections: &[Range<usize>]) -> Vec<RangeInclusive<usize>> {
        let mut rows: Vec<_> = selections.iter().map(|range| self.rows(range)).collect();
        rows.sort_by_key(|rows| *rows.start());
        let mut blocks: Vec<RangeInclusive<usize>> = Vec::new();
        for rows in rows {
            match blocks.last_mut() {
                Some(last) if rows.start() <= last.end() => {
                    *last = *last.start()..=*last.end().max(rows.end());
                }
                _ => blocks.push(rows),
            }
        }
        blocks
    }

    fn comment_rows(&self, rows: RangeInclusive<usize>, token: &str, edits: &mut Edits) {
        let lines: Vec<(usize, String)> = rows.map(|row| (row, self.line(row))).collect();
        let content = |line: &str| leading_whitespace(line).len();
        let commented = |line: &str| {
            line.get(content(line)..content(line) + token.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(token))
        };
        let only_blank = lines.iter().all(|(_, line)| line.trim().is_empty());
        let remove = !only_blank
            && lines
                .iter()
                .all(|(_, line)| line.trim().is_empty() || commented(line));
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
        caret: Option<usize>,
        (open, close): (&str, &str),
        edits: &mut Edits,
    ) {
        let (first, last) = (*rows.start(), *rows.end());
        let (first_line, last_line) = (self.line(first), self.line(last));
        let (first_start, last_start) = (self.line_start(first), self.line_start(last));
        let content = leading_whitespace(&first_line).len();
        // The comment around the caret, else the one that spans the lines.
        let found = caret
            .filter(|_| first == last)
            .and_then(|caret| {
                let at = caret - first_start;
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
            Some((start, end)) => {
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
            None => {
                let (start, end) = (first_start + content, last_start + last_line.len());
                if start == end {
                    edits.push((start..start, format!("{open}  {close}")));
                } else {
                    edits.push((start..start, format!("{open} ")));
                    edits.push((end..end, format!(" {close}")));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::language::detect, *};

    /// `‸` is a caret, `«…»` a selection with the caret at its end.
    fn parse(marked: &str) -> (Rope, Vec<Range<usize>>) {
        let mut text = String::new();
        let mut carets = Vec::new();
        let mut anchor = None;
        for character in marked.chars() {
            match character {
                '‸' => carets.push(text.len()..text.len()),
                '«' => anchor = Some(text.len()),
                '»' => carets.push(anchor.take().expect("a selection begins")..text.len()),
                other => text.push(other),
            }
        }
        (Rope::from(text.as_str()), carets)
    }

    fn show(text: &str, selections: &[Range<usize>]) -> String {
        let mut marks: Vec<(usize, char)> = selections
            .iter()
            .flat_map(|range| {
                if range.is_empty() {
                    vec![(range.start, '‸')]
                } else {
                    vec![(range.start, '«'), (range.end, '»')]
                }
            })
            .collect();
        marks.sort_by_key(|(at, _)| *at);
        let mut shown = text.to_owned();
        for (at, mark) in marks.into_iter().rev() {
            shown.insert(at, mark);
        }
        shown
    }

    fn toggle_with(file: &str, tabs: bool, marked: &str) -> String {
        let (text, selections) = parse(marked);
        let indentation = Indentation { size: 4, tabs };
        match toggle_comment(&text, detect(file), indentation, &selections) {
            None => marked.to_owned(),
            Some(change) => {
                let mut text = text.to_string();
                for (range, new) in change.edits.iter().rev() {
                    text.replace_range(range.clone(), new);
                }
                show(&text, &change.selections)
            }
        }
    }

    fn toggle(file: &str, marked: &str) -> String {
        toggle_with(file, false, marked)
    }

    #[test]
    fn toggling_a_line_comment_adds_and_removes_it() {
        assert_eq!(toggle("a.rs", "    le‸t a;"), "    // le‸t a;");
        assert_eq!(toggle("a.rs", "    // le‸t a;"), "    le‸t a;");
        assert_eq!(toggle("a.py", "größe = 1‸"), "# größe = 1‸");
        // The comments line up with the least indented line; blank lines stay.
        assert_eq!(
            toggle("a.rs", "«if a {\n\n        b();\n}\n»c"),
            "// «if a {\n\n//         b();\n// }\n»c"
        );
        // One line without a comment adds one everywhere.
        assert_eq!(toggle("a.rs", "«// a\nb»"), "// «// a\n// b»");
        assert_eq!(toggle("a.rs", "«//a\n// b»"), "«a\nb»");
        assert_eq!(toggle("a.rs", "‸"), "// ‸");
        assert_eq!(toggle_with("a.go", true, "\t\ta‸"), "\t\t// a‸");
        assert_eq!(toggle("a.bat", "rem echo‸"), "echo‸");
        // Several carets, right to left text and emoji.
        assert_eq!(
            toggle("a.rs", "let a = \"مرحبا\";‸\nlet b;\nlet c = \"👩‍💻\";‸"),
            "// let a = \"مرحبا\";‸\nlet b;\n// let c = \"👩‍💻\";‸"
        );
    }

    #[test]
    fn commenting_keeps_windows_line_breaks() {
        assert_eq!(toggle("a.rs", "«a\r\nb»\r\n"), "// «a\r\n// b»\r\n");
    }

    #[test]
    fn a_language_without_line_comments_wraps_the_lines() {
        assert_eq!(toggle("a.html", "  <b>‸</b>"), "  <!-- <b>‸</b> -->");
        assert_eq!(toggle("a.html", "  <!-- <b>‸</b> -->"), "  <b>‸</b>");
        assert_eq!(
            toggle("a.css", "«a {\n  b: c;\n}»"),
            "/* «a {\n  b: c;\n}» */"
        );
        assert_eq!(
            toggle("a.css", "«/* a {\n  b: c;\n} */»"),
            "«a {\n  b: c;\n}»"
        );
        assert_eq!(toggle("a.txt", "a‸"), "a‸");
    }
}
