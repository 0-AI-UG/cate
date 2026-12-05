//! `cate terminal read`: the active buffer as plain text, as the legacy
//! headless screen read it. A soft-wrapped row joins the line it continues,
//! trailing blanks and trailing empty rows are dropped, and only the last
//! `lines` lines are kept when asked.
use super::*;
use alacritty_terminal::index::{Column, Line, Point};
use cate_protocol::external_api::{MAX_TERMINAL_READ_BYTES, TerminalText};

impl TerminalScreen {
    pub(crate) fn read_text(&self, lines: Option<u32>) -> TerminalText {
        let grid = self.term.grid();
        let top = -(grid.history_size() as i32);
        let bottom = i32::from(self.size.rows) - 1;
        let last = Column(usize::from(self.size.cols).saturating_sub(1));
        let text = self.term.bounds_to_string(
            Point::new(Line(top), Column(0)),
            Point::new(Line(bottom), last),
        );
        let mut rows: Vec<&str> = text.split('\n').collect();
        while rows.last().is_some_and(|row| row.trim_end().is_empty()) {
            rows.pop();
        }
        let wanted = lines.map_or(rows.len(), |lines| lines as usize);
        let mut truncated = false;
        let mut kept: Vec<String> = Vec::new();
        let mut bytes = 0;
        for row in rows.iter().rev().take(wanted) {
            let row = row.trim_end();
            let cost = row.len() + usize::from(!kept.is_empty());
            if bytes + cost > MAX_TERMINAL_READ_BYTES {
                truncated = true;
                break;
            }
            bytes += cost;
            kept.push(row.to_owned());
        }
        kept.reverse();
        TerminalText {
            alternate: self.term.mode().contains(TermMode::ALT_SCREEN),
            text: kept.join("\n"),
            truncated,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(rows: u16, cols: u16) -> TerminalScreen {
        TerminalScreen::new(
            NativePtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            },
            TerminalOptions {
                history_lines: 100,
                palette: TerminalPalette {
                    ansi: [[0, 0, 0]; 16],
                    foreground: [255, 255, 255],
                    background: [0, 0, 0],
                    cursor: [255, 255, 255],
                },
            },
        )
        .unwrap()
    }

    #[test]
    fn reads_scrollback_and_screen_joining_wrapped_rows() {
        let mut s = screen(3, 10);
        s.feed(b"one  \r\ntwo\r\nabcdefghijKLM\r\nlast\r\n")
            .unwrap();
        let read = s.read_text(None);
        assert_eq!(read.text, "one\ntwo\nabcdefghijKLM\nlast");
        assert!(!read.alternate && !read.truncated);
        assert_eq!(s.read_text(Some(2)).text, "abcdefghijKLM\nlast");
        assert_eq!(s.read_text(Some(9)).text, read.text);
    }

    #[test]
    fn reads_the_alternate_screen_without_history() {
        let mut s = screen(3, 10);
        s.feed(b"history\r\n\x1b[?1049h\x1b[Hfull screen").unwrap();
        let read = s.read_text(None);
        assert!(read.alternate);
        assert_eq!(read.text, "full screen");
    }
}
