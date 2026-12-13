//! Which indentation a file uses, guessed as Monaco's `guessIndentation`
//! does, and the columns that follow from it.

use gpui_kit::component::input::{Rope, RopeExt};

/// Monaco looks at most at this many lines.
const GUESS_LINES: usize = 10_000;
/// Enough of one line to see its indentation and whether a comma ends it.
const GUESS_LINE_BYTES: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Indentation {
    /// The columns of one step, and of one tab.
    pub size: usize,
    pub tabs: bool,
}

impl Default for Indentation {
    /// Monaco's default for a file that says nothing.
    fn default() -> Self {
        Self {
            size: 4,
            tabs: false,
        }
    }
}

impl Indentation {
    pub fn guess(text: &Rope) -> Self {
        let default = Self::default();
        let (mut with_tabs, mut with_spaces) = (0usize, 0usize);
        // How often a line is this many spaces off the one before it.
        let mut steps = [0usize; 9];
        let mut previous = Line::default();
        for row in 0..text.lines_len().min(GUESS_LINES) {
            let line = text.slice_line(row);
            if line.len() > GUESS_LINE_BYTES {
                continue;
            }
            let Some(line) = Line::new(line.to_string()) else {
                continue;
            };
            let indent = &line.text.as_bytes()[..line.indent];
            if indent.contains(&b'\t') {
                with_tabs += 1;
            } else if indent.len() > 1 {
                with_spaces += 1;
            }
            let (step, aligned) = line.step_from(&previous);
            if aligned && step != default.size {
                continue;
            }
            if let Some(count) = steps.get_mut(step) {
                *count += 1;
            }
            previous = line;
        }
        if with_tabs > with_spaces {
            return Self {
                tabs: true,
                ..default
            };
        }
        let mut size = default.size;
        let mut best = 0;
        for guess in [2, 4, 6, 8, 3, 5, 7] {
            if steps[guess] > best {
                best = steps[guess];
                size = guess;
            }
        }
        // Two wins over four even when it is not the most frequent step.
        if size == 4 && steps[4] > 0 && steps[2] > 0 && steps[2] * 2 >= steps[4] {
            size = 2;
        }
        Self { size, tabs: false }
    }

    /// The column at the end of `text`, with each tab at its stop.
    pub fn width(self, text: &str) -> usize {
        text.chars().fold(0, |column, character| match character {
            '\t' => self.next_stop(column),
            _ => column + 1,
        })
    }

    pub fn next_stop(self, column: usize) -> usize {
        column + self.size - column % self.size
    }

    pub fn previous_stop(self, column: usize) -> usize {
        column.saturating_sub(1) / self.size * self.size
    }

    /// The whitespace that reaches `column`.
    pub fn text(self, column: usize) -> String {
        if self.tabs {
            "\t".repeat(column / self.size) + &" ".repeat(column % self.size)
        } else {
            " ".repeat(column)
        }
    }
}

#[derive(Default)]
struct Line {
    text: String,
    indent: usize,
}

impl Line {
    /// `None` for a line of whitespace.
    fn new(text: String) -> Option<Self> {
        let text = text.strip_suffix('\r').map_or(text.clone(), str::to_owned);
        let indent = text.find(|character| character != ' ' && character != '\t')?;
        Some(Self { text, indent })
    }

    /// The difference of the two indentations in spaces, and whether it looks
    /// like alignment instead of a step.
    fn step_from(&self, previous: &Self) -> (usize, bool) {
        let (before, after) = (
            &previous.text.as_bytes()[..previous.indent],
            &self.text.as_bytes()[..self.indent],
        );
        let common = before
            .iter()
            .zip(after)
            .take_while(|(before, after)| before == after)
            .count();
        let count = |rest: &[u8]| {
            let spaces = rest.iter().filter(|byte| **byte == b' ').count();
            (spaces, rest.len() - spaces)
        };
        let (before_spaces, before_tabs) = count(&before[common..]);
        let (after_spaces, after_tabs) = count(&after[common..]);
        if before_spaces > 0 && before_tabs > 0 || after_spaces > 0 && after_tabs > 0 {
            return (0, false);
        }
        let spaces = before_spaces.abs_diff(after_spaces);
        let tabs = before_tabs.abs_diff(after_tabs);
        if tabs == 0 {
            let aligned = spaces > 0
                && after_spaces > 0
                && previous.text.as_bytes().get(after_spaces - 1) == Some(&b' ')
                && self
                    .text
                    .as_bytes()
                    .get(after_spaces)
                    .is_some_and(|byte| *byte != b' ')
                && previous.text.ends_with(',');
            return (spaces, aligned);
        }
        if spaces.is_multiple_of(tabs) {
            (spaces / tabs, false)
        } else {
            (0, false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guess(text: &str) -> (usize, bool) {
        let guess = Indentation::guess(&Rope::from(text));
        (guess.size, guess.tabs)
    }

    #[test]
    fn a_file_keeps_the_indentation_it_has() {
        assert_eq!(guess(""), (4, false));
        assert_eq!(guess("plain\ntext\n"), (4, false));
        assert_eq!(guess("a {\n  b {\n    c\n  }\n}\n"), (2, false));
        assert_eq!(guess("a {\n    b {\n        c\n    }\n}\n"), (4, false));
        assert_eq!(guess("a {\n\tb {\n\t\tc\n\t}\n}\n"), (4, true));
        assert_eq!(guess("a:\r\n   größe: 1\r\n   b: 2\r\n"), (3, false));
        // Wide characters are content, not indentation.
        assert_eq!(guess("🙂 {\n  مرحبا\n}\n"), (2, false));
    }

    #[test]
    fn the_majority_decides_between_tabs_and_spaces() {
        assert_eq!(guess("a\n\tb\n\tc\n  d\n"), (4, true));
        assert_eq!(guess("a\n  b\n  c\n\td\n"), (2, false));
    }

    #[test]
    fn aligned_declarations_are_no_indentation() {
        assert_eq!(
            guess("const a = 1,\n      b = 2,\n      c = 3;\nif (a) {\n  b()\n}\n"),
            (2, false)
        );
    }

    #[test]
    fn columns_follow_tab_stops() {
        let tabs = Indentation {
            size: 4,
            tabs: true,
        };
        assert_eq!(tabs.width("\t \t"), 8);
        assert_eq!(tabs.text(10), "\t\t  ");
        assert_eq!(tabs.next_stop(8), 12);
        assert_eq!(tabs.previous_stop(8), 4);
        assert_eq!(tabs.previous_stop(7), 4);
        assert_eq!(tabs.previous_stop(0), 0);
        assert_eq!(Indentation::default().text(6), "      ");
    }
}
