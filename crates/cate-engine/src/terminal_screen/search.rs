use super::*;
use alacritty_terminal::{
    index::{Column, Line},
    term::cell::Flags,
};
use cate_protocol::{RpcErrorCode as E, terminal_rpc as rpc};
use std::collections::VecDeque;

struct Matcher {
    query: Vec<char>,
    prefix: Vec<usize>,
    matched: usize,
    cells: VecDeque<rpc::TerminalTextPoint>,
}
impl Matcher {
    fn new(query: &str, sensitive: bool) -> Self {
        let mut chars = Vec::new();
        for c in query.chars() {
            if sensitive {
                chars.push(c);
            } else {
                chars.extend(c.to_lowercase());
            }
        }
        let mut prefix = vec![0; chars.len()];
        for i in 1..chars.len() {
            let mut n = prefix[i - 1];
            while n > 0 && chars[i] != chars[n] {
                n = prefix[n - 1];
            }
            if chars[i] == chars[n] {
                n += 1;
            }
            prefix[i] = n;
        }
        Self {
            query: chars,
            prefix,
            matched: 0,
            cells: VecDeque::new(),
        }
    }
    fn reset(&mut self) {
        self.matched = 0;
        self.cells.clear();
    }
    fn push(&mut self, c: char, point: rpc::TerminalTextPoint) -> Option<rpc::TerminalSelection> {
        if self.cells.len() == self.query.len() {
            self.cells.pop_front();
        }
        self.cells.push_back(point);
        while self.matched > 0 && c != self.query[self.matched] {
            self.matched = self.prefix[self.matched - 1];
        }
        if c == self.query[self.matched] {
            self.matched += 1;
        }
        if self.matched != self.query.len() {
            return None;
        }
        self.matched = self.prefix[self.matched - 1];
        Some(rpc::TerminalSelection {
            start: *self.cells.front().expect("nonempty query match"),
            end: point,
            kind: rpc::TerminalSelectionKind::Linear,
        })
    }
}

impl TerminalScreen {
    pub(crate) fn search_text(
        &self,
        request: rpc::TerminalSearchRequest,
    ) -> Result<rpc::TerminalSearchReply, E> {
        if !request.valid() {
            return Err(E::InvalidRequest);
        }
        if request.cursor.revision != self.revision
            || usize::from(request.cursor.viewport) > self.term.grid().history_size()
        {
            return Err(E::Conflict);
        }
        let oldest = -(self.term.grid().history_size() as i16);
        if request.origin.is_some_and(|p| {
            p.line < oldest || p.line >= self.size.rows as i16 || p.col >= self.size.cols
        }) {
            return Err(E::InvalidRequest);
        }
        let mut matcher = Matcher::new(&request.query, request.case_sensitive);
        let (mut first, mut last, mut next, mut previous) = (None, None, None, None);
        let mut accept = |selection: rpc::TerminalSelection| {
            if let Some(origin) = request.origin {
                if selection.start > origin && next.is_none() {
                    next = Some(selection.clone());
                }
                if selection.start < origin {
                    previous = Some(selection.clone());
                }
            }
            first.get_or_insert_with(|| selection.clone());
            last = Some(selection);
        };
        for line in oldest..self.size.rows as i16 {
            for col in 0..self.size.cols {
                let cell =
                    &self.term.grid()[Point::new(Line(i32::from(line)), Column(usize::from(col)))];
                if cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                let point = rpc::TerminalTextPoint { line, col };
                if cell.flags.contains(Flags::HIDDEN) {
                    let width = 1 + usize::from(cell.flags.contains(Flags::WIDE_CHAR));
                    for _ in 0..width {
                        if let Some(selection) = matcher.push(' ', point) {
                            accept(selection);
                        }
                    }
                    continue;
                }
                let base = if matches!(cell.c, '\0' | '\t') {
                    ' '
                } else {
                    cell.c
                };
                for c in std::iter::once(base)
                    .chain(cell.zerowidth().unwrap_or_default().iter().copied())
                {
                    if request.case_sensitive {
                        if let Some(selection) = matcher.push(c, point) {
                            accept(selection);
                        }
                    } else {
                        for c in c.to_lowercase() {
                            if let Some(selection) = matcher.push(c, point) {
                                accept(selection);
                            }
                        }
                    }
                }
            }
            if !self.term.grid()[Point::new(
                Line(i32::from(line)),
                Column(usize::from(self.size.cols - 1)),
            )]
            .flags
            .contains(Flags::WRAPLINE)
            {
                matcher.reset();
            }
        }
        let (found, wrapped) = match (request.direction, request.origin) {
            (rpc::TerminalSearchDirection::Next, None) => (first, false),
            (rpc::TerminalSearchDirection::Previous, None) => (last, false),
            (rpc::TerminalSearchDirection::Next, Some(_)) => {
                let wrapped = next.is_none() && first.is_some();
                (next.or(first), wrapped)
            }
            (rpc::TerminalSearchDirection::Previous, Some(_)) => {
                let wrapped = previous.is_none() && last.is_some();
                (previous.or(last), wrapped)
            }
        };
        Ok(rpc::TerminalSearchReply {
            request,
            found,
            wrapped,
        })
    }
}
