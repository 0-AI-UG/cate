//! A second terminal that reads what a viewer gets shows what the screen
//! shows.

use super::*;
use crate::terminal_screen::{TerminalOptions, TerminalPalette};
use alacritty_terminal::{
    grid::Dimensions,
    index::{Column, Line},
    term::{
        TermMode,
        cell::{Cell, Flags},
    },
};
use cate_foundation::NativePtySize;

const SCROLLBACK: u16 = 500;

fn size(rows: u16, cols: u16) -> NativePtySize {
    NativePtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn screen(rows: u16, cols: u16) -> TerminalScreen {
    let palette = TerminalPalette {
        ansi: [[0; 3]; 16],
        foreground: [255; 3],
        background: [0; 3],
        cursor: [255; 3],
    };
    TerminalScreen::new(
        size(rows, cols),
        TerminalOptions {
            history_lines: 2_000,
            palette,
        },
    )
    .unwrap()
}

/// A viewer: its own terminal, fed with what its tap hands out.
struct Viewer {
    tap: Arc<VtTap>,
    screen: TerminalScreen,
    /// Every byte it was given.
    heard: Vec<u8>,
}

impl Viewer {
    fn attach(source: &mut TerminalScreen) -> Self {
        let mut viewer = Self {
            tap: source.vt_attach(SCROLLBACK),
            screen: screen(1, 1),
            heard: Vec::new(),
        };
        viewer.take(source);
        viewer
    }

    fn take(&mut self, source: &TerminalScreen) -> Option<Size> {
        let chunk = source.vt_take(&self.tap)?;
        if let Some(size) = chunk.reset {
            self.screen = screen(size.rows, size.cols);
        }
        self.heard.extend_from_slice(&chunk.bytes);
        for part in chunk.bytes.chunks(4096) {
            self.screen.feed(part).unwrap();
        }
        chunk.reset
    }

    #[track_caller]
    fn shows(&self, source: &TerminalScreen) {
        let (ours, theirs) = (&self.screen.term, &source.term);
        let mode = *theirs.mode();
        let shown = |mode: &TermMode| *mode & !TermMode::FOCUS_IN_OUT;
        assert_eq!(shown(ours.mode()), shown(&mode), "modes");
        let alternate = mode.contains(TermMode::ALT_SCREEN);
        let state = |t: &alacritty_terminal::Term<_>| {
            let s = t.replay_state();
            (
                s.scroll_region.clone(),
                s.tabstops.clone(),
                s.active_charset,
                s.keyboard_modes.to_vec(),
            )
        };
        assert_eq!(state(ours), state(theirs), "state");
        let rows = theirs.screen_lines() as i32;
        assert_eq!(ours.screen_lines() as i32, rows);
        assert_eq!(ours.columns(), theirs.columns());
        let history = if alternate {
            0
        } else {
            theirs.grid().history_size().min(usize::from(SCROLLBACK)) as i32
        };
        // A viewer keeps what scrolls past it, also beyond what it was given.
        assert!(
            alternate || ours.grid().history_size() as i32 >= history,
            "history {} {history}",
            ours.grid().history_size()
        );
        // Which cells say their row goes on is for copying and reflow, and a
        // cell written again (to leave a wrap due) forgets it.
        let ignored = Flags::WRAPLINE | Flags::LEADING_WIDE_CHAR_SPACER;
        for line in -history..rows {
            for column in 0..theirs.columns() {
                // A grid that is cut narrower keeps half of a wide character
                // at its edge, which is written as a blank.
                let cut = column + 1 == theirs.columns()
                    && theirs.grid()[Line(line)][Column(column)]
                        .flags
                        .contains(Flags::WIDE_CHAR);
                let cell = |term: &alacritty_terminal::Term<_>| {
                    let cell = &term.grid()[Line(line)][Column(column)];
                    (
                        if cell.c == '\t' || cut { ' ' } else { cell.c },
                        cell.fg,
                        cell.bg,
                        if cut {
                            cell.flags - ignored - Flags::WIDE_CHAR
                        } else {
                            cell.flags - ignored
                        },
                        cell.zerowidth().map(<[char]>::to_vec),
                        cell.hyperlink().map(|link| link.uri().to_owned()),
                    )
                };
                assert_eq!(cell(ours), cell(theirs), "line {line} column {column}");
            }
        }
        if alternate {
            // What leaving will bring back.
            let text = |grid: &alacritty_terminal::Grid<Cell>| {
                (-(grid.history_size().min(usize::from(SCROLLBACK)) as i32)
                    ..grid.screen_lines() as i32)
                    .map(|line| {
                        (0..grid.columns())
                            .map(|column| {
                                let cell = &grid[Line(line)][Column(column)];
                                if cell.c == '\t' { ' ' } else { cell.c }
                            })
                            .collect::<String>()
                            .trim_end()
                            .to_owned()
                    })
                    .collect::<Vec<_>>()
            };
            let (ours, theirs) = (
                text(ours.replay_state().inactive_grid),
                text(theirs.replay_state().inactive_grid),
            );
            assert_eq!(ours[ours.len() - theirs.len()..], theirs[..], "primary");
        }
        let cursor = |term: &alacritty_terminal::Term<_>| {
            let cursor = &term.grid().cursor;
            (
                cursor.point,
                cursor.input_needs_wrap,
                cursor.template.clone(),
            )
        };
        assert_eq!(cursor(ours), cursor(theirs), "cursor");
    }
}

#[test]
fn a_snapshot_draws_history_styles_links_modes_and_the_cursor() {
    let mut source = screen(6, 20);
    for line in 0..30 {
        source
            .feed(format!("line {line} \x1b[1;38;5;{line}mcolor\x1b[0m\r\n").as_bytes())
            .unwrap();
    }
    source
        .feed(
            concat!(
                "\x1b]8;id=a;https://example.com/x\x1b\\linked\x1b]8;;\x1b\\ \x1b[4:3;58;2;1;2;3mcurl\x1b[0m\r\n",
                "a wrapped line that goes on past the right edge \u{4e16}\u{754c} e\u{301}\r\n",
                "\x1b[44m   \x1b[0m\x1b[?1h\x1b[?2004h\x1b[?1002h\x1b[?1006h\x1b[?25l\x1b[2;5r\x1b[3;4H\x1b7",
                "\x1b[2 q\x1b(0lqk\x1b(B\x1b[5;20Hz"
            )
            .as_bytes(),
        )
        .unwrap();
    let viewer = Viewer::attach(&mut source);
    viewer.shows(&source);
    assert!(source.term.grid().cursor.input_needs_wrap);
    // A wrapped line stays one line, so it is copied as it was written.
    let wraps = |term: &alacritty_terminal::Term<_>| {
        (-(term.grid().history_size() as i32)..6)
            .filter(|line| {
                term.grid()[Line(*line)][Column(19)]
                    .flags
                    .contains(Flags::WRAPLINE)
            })
            .count()
    };
    assert!(wraps(&source.term) > 0);
    assert_eq!(wraps(&viewer.screen.term), wraps(&source.term));
    assert_eq!(
        viewer.screen.term.grid().saved_cursor.point,
        source.term.grid().saved_cursor.point
    );
}

#[test]
fn leaving_the_alternate_screen_brings_back_what_was_there_before() {
    let mut source = screen(5, 12);
    for line in 0..12 {
        source.feed(format!("shell {line}\r\n").as_bytes()).unwrap();
    }
    source
        .feed(b"\x1b[32m$ vim\x1b[?1049h\x1b[0;7m editor \x1b[0m\x1b[3;3Hbody")
        .unwrap();
    let mut viewer = Viewer::attach(&mut source);
    viewer.shows(&source);
    source.feed(b"\x1b[?1049l\r\ndone").unwrap();
    viewer.take(&source);
    viewer.shows(&source);
}

#[test]
fn a_viewer_that_attaches_inside_a_sequence_or_an_update_misses_nothing() {
    for (before, after) in [
        (&b"one \x1b[3"[..], &b"1mred"[..]),
        (b"two \xe4\xb8", b"\x96 wide"),
        (b"\x1b]8;;https://exa", b"mple.com\x07link\x1b]8;;\x07"),
        (b"\x1b[?2026h\x1b[2Jhalf a ", b"frame\x1b[?2026l"),
    ] {
        let mut source = screen(4, 20);
        source.feed(before).unwrap();
        let mut viewer = Viewer::attach(&mut source);
        source.feed(after).unwrap();
        viewer.take(&source);
        viewer.shows(&source);
    }
}

#[test]
fn a_character_split_between_reads_takes_nothing_with_it() {
    let text = "a\u{301}b\u{4e16}c\u{e9}d".as_bytes();
    for cut in 1..text.len() {
        let mut source = screen(2, 20);
        source.feed(&text[..cut]).unwrap();
        source.feed(&text[cut..]).unwrap();
        let row = &source.term.grid()[Line(0)];
        let shown: String = [0, 1, 2, 4, 5, 6]
            .map(|column| row[Column(column)].c)
            .iter()
            .collect();
        assert_eq!(shown, "ab\u{4e16}c\u{e9}d", "cut at {cut}");
    }
}

#[test]
fn output_never_makes_a_viewer_answer_or_keep_the_clipboard() {
    let mut source = screen(4, 40);
    let mut viewer = Viewer::attach(&mut source);
    let asking = concat!(
        "\x1b[6n\x1b[5n\x1b[c\x1b[>c\x1bZ\x1b[18t\x1b[?2004$p\x1b[>q\x1b[?u\x05",
        "\x1b]10;?\x07\x1b]4;1;?\x07\x1b]52;c;c2VjcmV0\x07\x1bP+q544e\x1b\\\x1b_Gi=1,a=q\x1b\\",
        "\x1b[?1004h\u{9b}6nshown"
    );
    source.feed(asking.as_bytes()).unwrap();
    viewer.take(&source);
    viewer.shows(&source);
    assert!(viewer.screen.pending_reply().is_empty());
    let heard = String::from_utf8_lossy(&viewer.heard);
    for unwanted in [
        "[6n", "[c", "[>c", "[18t", "$p", "?u", "]52", "?\x07", "?\x1b\\", "P+q", "_G", "1004",
        "\u{9b}", "\x05",
    ] {
        assert!(!heard.contains(unwanted), "{unwanted:?} in {heard:?}");
    }
    assert!(heard.contains("shown"));
    // Nor does a snapshot.
    let late = Viewer::attach(&mut source);
    assert!(late.screen.pending_reply().is_empty());
}

#[test]
fn a_viewer_that_stays_behind_starts_over_and_holds_nobody_back() {
    let mut source = screen(4, 20);
    let slow = source.vt_attach(SCROLLBACK);
    assert!(source.vt_take(&slow).unwrap().reset.is_some());
    let mut fast = Viewer::attach(&mut source);
    let block = vec![b'x'; 16 * 1024];
    for _ in 0..VIEWER_BACKLOG / block.len() + 2 {
        source.feed(&block).unwrap();
        assert_eq!(fast.take(&source), None);
    }
    fast.shows(&source);
    assert!(slow.waiting().bytes.is_empty());
    let again = source.vt_take(&slow).unwrap();
    assert!(again.reset.is_some());
    assert!(again.bytes.len() < VIEWER_BACKLOG);
    source.feed(b"live").unwrap();
    assert_eq!(source.vt_take(&slow).unwrap().bytes, b"live");

    // Waiting too long does the same.
    source.feed(b"one").unwrap();
    slow.waiting().since = Instant::now() - VIEWER_LAG - Duration::from_millis(1);
    source.feed(b"two").unwrap();
    assert!(source.vt_take(&slow).unwrap().reset.is_some());
}

/// A small deterministic generator, so a failure can be repeated.
struct Random {
    state: u64,
    /// Wide characters. Without them, edits and jumps inside a row instead:
    /// the emulator keeps a half of a wide character that such a change
    /// parted, which no terminal that reads the screen can be given.
    wide: bool,
}

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        self.state % limit
    }

    fn output(&mut self) -> Vec<u8> {
        let (a, b) = (self.below(12) + 1, self.below(30) + 1);
        let kind = self.below(26);
        // What moves into the middle of a row, or edits one.
        if self.wide && matches!(kind, 10 | 11 | 14 | 15 | 20 | 24) {
            return b"\r\n".to_vec();
        }
        match kind {
            0..=6 => "words and more words "
                .repeat(self.below(4) as usize + 1)
                .into_bytes(),
            7 if self.wide => "\u{4e16}\u{754c}\u{1f600}e\u{301}".into(),
            7 => "e\u{301}".into(),
            8 | 9 => b"\r\n".to_vec(),
            10 => format!("\x1b[{a};{b}H").into_bytes(),
            11 => {
                format!("\x1b[{}{}", a, ['A', 'B', 'C', 'D'][self.below(4) as usize]).into_bytes()
            }
            12 => format!(
                "\x1b[{}m",
                [0, 1, 3, 4, 7, 31, 42, 90][self.below(8) as usize]
            )
            .into_bytes(),
            13 => format!("\x1b[38;2;{a};{b};9;48;5;{}m", self.below(255)).into_bytes(),
            14 => format!("\x1b[{}J", self.below(3)).into_bytes(),
            15 => format!("\x1b[{}K", self.below(3)).into_bytes(),
            16 => format!("\x1b[{};{}r", a, a + b).into_bytes(),
            17 => b"\x1b[r".to_vec(),
            18 => b"\x1b[?1049h".to_vec(),
            19 => b"\x1b[?1049l".to_vec(),
            20 => format!(
                "\x1b[{}{}",
                self.below(3) + 1,
                ['L', 'M', '@', 'P', 'X'][self.below(5) as usize]
            )
            .into_bytes(),
            21 => b"\x1bM".to_vec(),
            22 => b"\x1b[6n\x1b[c".to_vec(),
            23 => format!(
                "\x1b[?{}{}",
                [1, 7, 25, 1000, 1006, 2004][self.below(6) as usize],
                ['h', 'l'][self.below(2) as usize]
            )
            .into_bytes(),
            24 => b"\t".to_vec(),
            _ => "\u{2500}".repeat(40).into_bytes(),
        }
    }
}

#[test]
fn a_viewer_follows_heavy_output_resizes_and_the_alternate_screen() {
    for seed in 1..=150 {
        let mut random = Random {
            state: seed * 2_654_435_761,
            wide: seed % 2 == 0,
        };
        let mut source = screen(8, 24);
        let mut viewer: Option<Viewer> = None;
        let mut pending = Vec::new();
        for step in 0..600 {
            if random.below(90) == 0 {
                let rows = 4 + random.below(8) as u16;
                let cols = 10 + random.below(30) as u16;
                source.resize(size(rows, cols)).unwrap();
            }
            pending.extend(random.output());
            // Chunks end anywhere, also inside a sequence or a character.
            let cut = random.below(pending.len() as u64 + 1) as usize;
            let rest = pending.split_off(cut);
            if !pending.is_empty() {
                source.feed(&pending).unwrap();
            }
            source.consume_reply(source.pending_reply().len());
            pending = rest;
            if viewer.is_none() && random.below(60) == 0 {
                viewer = Some(Viewer::attach(&mut source));
            }
            if let Some(viewer) = &mut viewer
                && random.below(5) == 0
            {
                viewer.take(&source);
                assert!(
                    viewer.screen.pending_reply().is_empty(),
                    "seed {seed} step {step}"
                );
                viewer.shows(&source);
            }
        }
        source.feed(&pending).unwrap();
        source.consume_reply(source.pending_reply().len());
        let mut viewer = viewer.unwrap_or_else(|| Viewer::attach(&mut source));
        let before = viewer.heard.len();
        let reset = viewer.take(&source);
        println!(
            "FINAL {reset:?} {:?}",
            String::from_utf8_lossy(&viewer.heard[before..])
        );
        viewer.shows(&source);
        if source.term.mode().contains(TermMode::ALT_SCREEN) {
            source.feed(b"\x1b[?1049l").unwrap();
            viewer.take(&source);
            viewer.shows(&source);
        }
    }
}
