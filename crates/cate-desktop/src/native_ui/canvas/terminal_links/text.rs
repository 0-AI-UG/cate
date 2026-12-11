//! Web links and file paths (`src/main.rs:12:5`, as compilers, linters and
//! tests print them) written as plain text in a terminal's visible frame. The
//! runtime decides whether a path names a workspace file. A link runs
//! over rows only where the terminal soft-wrapped it (`WRAPLINE` on a row's
//! last cell); a newline the program wrote ends it, as in xterm's web links.

use super::{FileLink, Target};
use crate::native_ui::browser_tabs::web_url;
use cate_protocol::terminal_screen::{
    Frame, Link,
    attributes::{HIDDEN, LEADING_WIDE_CHAR_SPACER, WIDE_CHAR_SPACER, WRAPLINE},
};
use std::ops::Range;

/// Rows of a logical line looked at in either direction from the pressed row.
const MAX_WRAPPED_ROWS: usize = 32;

/// The plain-text web link or file path covering cell `(row, col)`, if any,
/// and the frame cells it is drawn in.
pub(super) fn text_link_at(frame: &Frame, row: u16, col: u16) -> Option<(Target, Range<usize>)> {
    let cols = usize::from(frame.size.cols);
    let rows = usize::from(frame.size.rows);
    let (row, col) = (usize::from(row), usize::from(col));
    if cols == 0 || row >= rows || col >= cols || frame.cells.len() < rows * cols {
        return None;
    }
    let wraps = |row: usize| frame.cells[row * cols + cols - 1].flags & WRAPLINE != 0;
    let mut first = row;
    while first > 0 && row - first < MAX_WRAPPED_ROWS && wraps(first - 1) {
        first -= 1;
    }
    let mut last = row;
    while last + 1 < rows && last - row < MAX_WRAPPED_ROWS && wraps(last) {
        last += 1;
    }
    // Each character of the logical line and the cell index it was drawn in.
    let mut text = Vec::new();
    for (index, cell) in frame
        .cells
        .iter()
        .enumerate()
        .take((last + 1) * cols)
        .skip(first * cols)
    {
        if cell.flags & (WIDE_CHAR_SPACER | LEADING_WIDE_CHAR_SPACER) != 0 {
            continue;
        }
        if cell.flags & HIDDEN != 0 || cell.text.is_empty() || cell.text == "\t" {
            text.push((' ', index));
        } else {
            text.extend(cell.text.chars().map(|ch| (ch, index)));
        }
    }
    let target = row * cols + col;
    let chars: Vec<char> = text.iter().map(|(ch, _)| *ch).collect();
    let urls = find_urls(&chars);
    let paths = find_paths(&chars, &urls);
    let covers =
        |span: &Range<usize>| text[span.start].1 <= target && target <= text[span.end - 1].1;
    let (span, file) = urls
        .into_iter()
        .map(|span| (span, None))
        .chain(paths.into_iter().map(|(span, file)| (span, Some(file))))
        .find(|(span, _)| covers(span))?;
    let (start, end) = (text[span.start].1, text[span.end - 1].1);
    // A link cut off by the frame's edge is not the one to open: it may go on
    // in history above the top row or below the bottom one.
    let rows_above = frame.metadata.history_lines > frame.cursor.viewport;
    if (start == 0 && rows_above) || (end % cols == cols - 1 && wraps(end / cols)) {
        return None;
    }
    if let Some(file) = file {
        return Some((Target::File(file), start..end + 1));
    }
    let uri: String = text[span].iter().map(|(ch, _)| *ch).collect();
    let url = web_url(&uri)?;
    Some((
        Target::Link(Link {
            id: String::new(),
            uri: url.into(),
        }),
        start..end + 1,
    ))
}

/// Path tokens outside `urls`, as the legacy runtime matched them: an
/// optional `/`, `./` or `../`, one or more `segment/`, then `name.ext`, then
/// an optional `:line` or `:line:column`. A bare file name is not a link.
fn find_paths(text: &[char], urls: &[Range<usize>]) -> Vec<(Range<usize>, FileLink)> {
    let part = |ch: char| ch.is_ascii_alphanumeric() || "_.@+-/".contains(ch);
    let digits = |from: usize| {
        let end = (from..text.len())
            .find(|at| !text[*at].is_ascii_digit())
            .unwrap_or(text.len());
        let value = text[from..end]
            .iter()
            .collect::<String>()
            .parse::<u32>()
            .ok();
        (end, value.filter(|n| *n > 0))
    };
    let mut found = Vec::new();
    let mut at = 0;
    while at < text.len() {
        if !part(text[at]) {
            at += 1;
            continue;
        }
        let start = at;
        while at < text.len() && part(text[at]) {
            at += 1;
        }
        // A sentence's full stop after the path is not part of it.
        let mut end = at;
        while end > start && text[end - 1] == '.' {
            end -= 1;
        }
        let path: String = text[start..end].iter().collect();
        if !is_path(&path) || urls.iter().any(|url| start < url.end && end > url.start) {
            continue;
        }
        let (mut line, mut column) = (None, None);
        let mut span_end = end;
        if end == at && text.get(end) == Some(&':') {
            let (after, value) = digits(end + 1);
            if let Some(value) = value {
                (line, span_end) = (Some(value), after);
                if text.get(after) == Some(&':') {
                    let (after, value) = digits(after + 1);
                    if let Some(value) = value {
                        (column, span_end) = (Some(value), after);
                    }
                }
            }
        }
        at = at.max(span_end);
        found.push((start..span_end, FileLink { path, line, column }));
    }
    found
}

fn is_path(path: &str) -> bool {
    let body = path
        .strip_prefix("../")
        .or_else(|| path.strip_prefix("./"))
        .or_else(|| path.strip_prefix('/'))
        .unwrap_or(path);
    let segments: Vec<&str> = body.split('/').collect();
    let Some((name, folders)) = segments.split_last() else {
        return false;
    };
    let extension = name.rsplit_once('.');
    !folders.is_empty()
        && folders.iter().all(|folder| !folder.is_empty())
        && extension.is_some_and(|(stem, ext)| {
            !stem.is_empty()
                && ext.starts_with(|ch: char| ch.is_ascii_alphabetic())
                && ext
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        })
}

/// Character ranges of `http://` / `https://` links in `text`, using xterm's
/// web-links rules: a URL stops at whitespace, quotes and brackets, and does
/// not end in punctuation. One a program cut short (`…`) is skipped.
fn find_urls(text: &[char]) -> Vec<Range<usize>> {
    const STOP: &[char] = &[
        '"', '\'', '!', '*', '(', ')', '{', '}', '|', '\\', '^', '<', '>', '`',
    ];
    const NOT_LAST: &[char] = &[
        '"', '\'', ':', ',', '.', '!', '?', '{', '}', '|', '\\', '^', '~', '[', ']', '`', '(', ')',
        '<', '>',
    ];
    let mut found = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let Some(scheme) = ["https://", "http://", "HTTPS://", "HTTP://"]
            .into_iter()
            .find(|scheme| {
                text[at..]
                    .iter()
                    .copied()
                    .take(scheme.len())
                    .eq(scheme.chars())
            })
        else {
            at += 1;
            continue;
        };
        let body = at + scheme.len();
        let mut end = body;
        while end < text.len() && !text[end].is_whitespace() && !STOP.contains(&text[end]) {
            end += 1;
        }
        while end > body && NOT_LAST.contains(&text[end - 1]) {
            end -= 1;
        }
        if end > body && text[end - 1] != '…' {
            found.push(at..end);
        }
        at = end.max(at + 1);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::EpochId;
    use cate_protocol::terminal_screen::{
        Caret, Cell, Cursor, Metadata, Shape, Size, attributes::WIDE_CHAR,
    };

    fn frame(lines: &[&str], cols: u16) -> Frame {
        let mut cells = Vec::new();
        for line in lines {
            let mut row: Vec<Cell> = line
                .chars()
                .map(|ch| Cell {
                    text: ch.to_string(),
                    ..Cell::default()
                })
                .collect();
            row.resize(usize::from(cols), Cell::default());
            cells.extend(row);
        }
        Frame {
            cursor: Cursor {
                epoch: EpochId::new("terminal-text-link").unwrap(),
                terminal: 1,
                revision: 1,
                viewport: 0,
            },
            size: Size {
                rows: lines.len() as u16,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            },
            metadata: Metadata {
                caret: Caret {
                    row: 0,
                    col: 0,
                    shape: Shape::Block,
                    blinking: false,
                },
                modes: 0,
                palette: vec![[0; 3]; 269],
                links: vec![],
                title: String::new(),
                history_lines: 0,
                scrolled_lines: 0,
                selection_generation: 0,
                blocked: false,
                clipboard_requests_denied: 0,
            },
            cells,
        }
    }

    fn wrap(frame: &mut Frame, row: usize) {
        let cols = usize::from(frame.size.cols);
        frame.cells[row * cols + cols - 1].flags |= WRAPLINE;
    }

    fn uri(frame: &Frame, row: u16, col: u16) -> Option<String> {
        match text_link_at(frame, row, col)?.0 {
            Target::Link(link) => Some(link.uri),
            Target::File(_) => None,
        }
    }

    #[test]
    fn dev_server_urls_open_from_any_of_their_cells_without_trailing_punctuation() {
        let frame = frame(&["  Local: http://localhost:5173/. (ready)"], 40);
        for col in [9, 20, 30] {
            assert_eq!(
                uri(&frame, 0, col).as_deref(),
                Some("http://localhost:5173/")
            );
        }
        assert_eq!(uri(&frame, 0, 31), None);
        assert_eq!(uri(&frame, 0, 2), None);
    }

    #[test]
    fn legacy_terminal_parts_locate_exact_wrapped_link_cells_and_ignore_blank_and_prose() {
        let mut frame = frame(&["one", "see https://exam", "ple.com/aa", "last", ""], 16);
        wrap(&mut frame, 1);
        for (row, col) in [(1, 4), (1, 15), (2, 0), (2, 9)] {
            let (Target::Link(link), cells) = text_link_at(&frame, row, col).unwrap() else {
                panic!("expected a web link at {row}:{col}");
            };
            assert_eq!(link.uri, "https://example.com/aa");
            assert_eq!(cells, 20..42);
        }
        for (row, col) in [(1, 3), (2, 10), (3, 0), (4, 0)] {
            assert_eq!(text_link_at(&frame, row, col), None, "{row}:{col}");
        }
    }

    #[test]
    fn soft_wrapped_urls_join_rows_but_hard_newlines_end_them() {
        let mut wrapped = frame(&["see https://example.", "test/a?b=1 ok"], 20);
        wrap(&mut wrapped, 0);
        for (row, col) in [(0, 6), (1, 3)] {
            assert_eq!(
                uri(&wrapped, row, col).as_deref(),
                Some("https://example.test/a?b=1")
            );
        }
        assert_eq!(uri(&wrapped, 1, 12), None);
        // Hover underlines the link's cells on both rows.
        assert_eq!(text_link_at(&wrapped, 1, 0).unwrap().1, 4..30);

        let hard = frame(&["see https://example.", "test/a?b=1 ok"], 20);
        assert_eq!(uri(&hard, 0, 6).as_deref(), Some("https://example/"));
        assert_eq!(uri(&hard, 1, 3), None);
    }

    #[test]
    fn links_cut_by_the_frame_edge_or_by_the_program_are_not_opened() {
        let mut bottom = frame(&["x", "go https://example.test/lo"], 26);
        wrap(&mut bottom, 1);
        assert_eq!(uri(&bottom, 1, 5), None);

        let mut top = frame(&["https://example.test/rest"], 30);
        assert!(uri(&top, 0, 3).is_some());
        top.metadata.history_lines = 4;
        top.metadata.scrolled_lines = 4;
        assert_eq!(uri(&top, 0, 3), None);
        top.cursor.viewport = 4;
        assert!(uri(&top, 0, 3).is_some());

        let cut = frame(&["https://example.test/very/lon…"], 30);
        assert_eq!(uri(&cut, 0, 3), None);
        let credentials = frame(&["https://user:pw@example.test/"], 30);
        assert_eq!(uri(&credentials, 0, 3), None);
    }

    #[test]
    fn wide_cells_keep_columns_aligned_with_the_link_text() {
        // The row reads "界" in cells 0-1, a space in 2 and the link from 3.
        let mut frame = frame(&["界  http://a.test/x"], 20);
        frame.cells[0].flags = WIDE_CHAR;
        frame.cells[1] = Cell {
            text: String::new(),
            flags: WIDE_CHAR_SPACER,
            ..Cell::default()
        };
        assert_eq!(uri(&frame, 0, 3).as_deref(), Some("http://a.test/x"));
        assert_eq!(uri(&frame, 0, 2), None);
    }

    fn file(frame: &Frame, row: u16, col: u16) -> Option<(String, Option<u32>, Option<u32>)> {
        match text_link_at(frame, row, col)?.0 {
            Target::File(file) => Some((file.path, file.line, file.column)),
            Target::Link(_) => None,
        }
    }

    #[test]
    fn compiler_style_paths_carry_their_line_and_column() {
        let frame = frame(
            &["error at src/main.rs:12:5: oops (./lib/a.ts:3) see ../x/y.md."],
            64,
        );
        assert_eq!(
            file(&frame, 0, 12),
            Some(("src/main.rs".into(), Some(12), Some(5)))
        );
        // The position is part of the link's cells.
        assert_eq!(text_link_at(&frame, 0, 9).unwrap().1, 9..25);
        assert_eq!(
            file(&frame, 0, 34),
            Some(("./lib/a.ts".into(), Some(3), None))
        );
        assert_eq!(file(&frame, 0, 52), Some(("../x/y.md".into(), None, None)));
        assert_eq!(file(&frame, 0, 2), None);
    }

    #[test]
    fn a_mixed_terminal_line_preserves_each_link_and_excludes_punctuation() {
        let line = "see https://example.com/a/b.ts?x=1. and src/foo.ts:12:5, then ./lib/b.js";
        let frame = frame(&[line], 80);

        for token in [
            "https://example.com/a/b.ts?x=1",
            "src/foo.ts:12:5",
            "./lib/b.js",
        ] {
            let start = line.find(token).unwrap();
            let end = start + token.len();
            for col in start..end {
                assert_eq!(
                    text_link_at(&frame, 0, col as u16).unwrap().1,
                    start..end,
                    "{token} at column {col}",
                );
            }
            assert!(text_link_at(&frame, 0, end as u16).is_none());
        }
        assert_eq!(
            uri(&frame, 0, 4).as_deref(),
            Some("https://example.com/a/b.ts?x=1"),
        );
        assert_eq!(
            file(&frame, 0, line.find("src/foo.ts").unwrap() as u16),
            Some(("src/foo.ts".into(), Some(12), Some(5))),
        );
        assert_eq!(
            file(&frame, 0, line.find("./lib/b.js").unwrap() as u16),
            Some(("./lib/b.js".into(), None, None)),
        );
    }

    #[test]
    fn bare_names_prose_and_url_paths_are_not_file_links() {
        let frame = frame(&["main.rs and/or https://a.test/src/b.rs v1.2/3"], 48);
        assert_eq!(file(&frame, 0, 2), None);
        assert_eq!(file(&frame, 0, 10), None);
        assert_eq!(file(&frame, 0, 30), None);
        assert_eq!(
            uri(&frame, 0, 30).as_deref(),
            Some("https://a.test/src/b.rs")
        );
        assert_eq!(file(&frame, 0, 44), None);
    }

    #[test]
    #[ignore = "gap: terminal-text-links-drop-windows-path-spellings"]
    fn legacy_terminal_links_keep_windows_separators_and_drive_prefixes() {
        for (text, path, line, column) in [
            (
                "/Users/x/proj/file.tsx:10:2",
                "/Users/x/proj/file.tsx",
                10,
                Some(2),
            ),
            ("../shared/types.ts:7", "../shared/types.ts", 7, None),
        ] {
            assert_eq!(
                file(&frame(&[text], 40), 0, 0),
                Some((path.into(), Some(line), column))
            );
        }

        let windows = [
            (r"src\foo.ts:12:5", r"src\foo.ts", 12, Some(5)),
            (
                r"C:\Users\x\foo.tsx:10:2",
                r"C:\Users\x\foo.tsx",
                10,
                Some(2),
            ),
            ("C:/Users/x/file.ts:3", "C:/Users/x/file.ts", 3, None),
        ];
        let observed = windows.map(|(text, _, _, _)| file(&frame(&[text], 40), 0, 0));
        let expected =
            windows.map(|(_, path, line, column)| Some((path.into(), Some(line), column)));
        assert_eq!(observed, expected);
    }

    #[test]
    fn legacy_terminal_links_stop_at_program_newlines_across_widths() {
        use std::collections::BTreeSet;

        fn links(lines: &[&str], width: u16) -> BTreeSet<String> {
            let mut rows = Vec::new();
            let mut soft_wrapped = Vec::new();
            for line in lines {
                let glyphs: Vec<_> = line.chars().collect();
                for (index, row) in glyphs.chunks(usize::from(width)).enumerate() {
                    if (index + 1) * usize::from(width) < glyphs.len() {
                        soft_wrapped.push(rows.len());
                    }
                    rows.push(row.iter().collect::<String>());
                }
            }
            let rows: Vec<_> = rows.iter().map(String::as_str).collect();
            let mut frame = frame(&rows, width);
            for row in soft_wrapped {
                wrap(&mut frame, row);
            }
            let mut found = BTreeSet::new();
            for row in 0..frame.size.rows {
                for col in 0..width {
                    if let Some((_, span)) = text_link_at(&frame, row, col) {
                        found.insert(
                            frame.cells[span]
                                .iter()
                                .map(|cell| cell.text.as_str())
                                .collect(),
                        );
                    }
                }
            }
            found
        }

        let url = "https://example.test/artifact/BH3uwBtUUsJ3U4uPV2reUX";
        let command = format!("fixture@host project % {url}");
        let error = format!("zsh: no such file or directory: {url}");
        let shell: [&str; 4] = [
            &command,
            &error,
            "fixture@host project % ",
            "fixture@host project % ",
        ];
        for width in 30..=120 {
            assert_eq!(
                links(&shell, width),
                BTreeSet::from([url.into()]),
                "{width} columns"
            );
        }

        let mixed = [
            "fixture@host cate % git push",
            "remote: Create a pull request for 'feature/links' on GitHub by visiting:",
            "remote:      https://github.com/example/cate/pull/new/feature/links",
            "remote:",
            "To github.com:example/cate.git",
            "fixture@host cate % open https://example.test/docs/",
            "fixture@host cate % ls src/services/terminal/runtime/",
            "src/services/terminal/runtime/links.ts",
            "src/services/terminal/runtime/loginEnv.ts",
            "src/services/terminal/runtime/procfs.ts",
            "src/services/terminal/runtime/README.md",
            "  modified:   src/services/terminal/runtime/links.ts",
            "src/app.ts:12:5 - error TS2322: Type 'string' is not assignable to type 'number'.",
            "npm warn deprecated glob@7.2.3: Glob versions prior to v9 are no longer supported, see https://github.com/isaacs/node-glob/issues/",
            "https://registry.npmjs.org/@xterm/headless/-/headless-5.5.0.tgz",
            "https://registry.npmjs.org/@xterm/xterm/-/xterm-5.5.0.tgz",
            "  ➜  Local:   http://localhost:5173/",
            "  ➜  Network: use --host to expose",
            "npm error A complete log of this run can be found in: /fixture/home/.npm/_logs/2026-10-14T08_52_02_000Z-debug-0.log",
            "fixture@host cate % ",
        ];
        let expected = links(&mixed, 256);
        assert!(expected.contains("src/app.ts:12:5"));
        assert!(expected.contains("http://localhost:5173/"));
        assert!(
            expected.contains("https://registry.npmjs.org/@xterm/headless/-/headless-5.5.0.tgz")
        );
        for width in 30..=140 {
            assert_eq!(links(&mixed, width), expected, "{width} columns");
        }
    }
}
