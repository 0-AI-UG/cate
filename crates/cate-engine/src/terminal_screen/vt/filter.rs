//! Cuts a program's output into whole sequences and drops those a viewer's
//! terminal would answer or keep for itself: queries, window operations,
//! clipboard writes, device strings and focus reporting.

/// A longer sequence is dropped whole.
const MAX_SEQUENCE: usize = 64 * 1024;
/// What the parser holds back during a synchronized update.
const MAX_SYNC: usize = 2 * 1024 * 1024;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum State {
    #[default]
    Ground,
    Escape,
    Control,
    /// An operating system command.
    Command,
    /// A device, application, privacy or start of string, none of which
    /// draws.
    String,
}

#[derive(Default)]
pub(in crate::terminal_screen) struct Filter {
    state: State,
    sequence: Vec<u8>,
    overflow: bool,
    /// An escape inside a string, which ends it.
    ending: bool,
    /// The bytes of an unfinished character.
    character: Vec<u8>,
    /// Output since a synchronized update began: the screen does not have it
    /// yet.
    synchronized: Option<Vec<u8>>,
    /// The mouse reports pixels, which the screen does not keep.
    pixel_mouse: bool,
}

impl Filter {
    /// Appends to `out` what a viewer may get of `bytes`.
    pub(in crate::terminal_screen) fn feed(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        for &byte in bytes {
            self.byte(byte, out);
        }
    }

    /// The screen caught up with a synchronized update that never ended.
    pub(in crate::terminal_screen) fn synchronized_over(&mut self) {
        self.synchronized = None;
    }

    /// What a viewer that starts from a snapshot needs beside it.
    pub(super) fn replay(&self, out: &mut Vec<u8>) {
        if self.pixel_mouse {
            out.extend_from_slice(b"\x1b[?1016h");
        }
        if let Some(held) = &self.synchronized {
            out.extend_from_slice(held);
        }
    }

    fn emit(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        out.extend_from_slice(bytes);
        if let Some(held) = &mut self.synchronized {
            if held.len() + bytes.len() > MAX_SYNC {
                self.synchronized = None;
            } else {
                held.extend_from_slice(bytes);
            }
        }
    }

    fn byte(&mut self, byte: u8, out: &mut Vec<u8>) {
        if !self.character.is_empty() {
            if byte & 0xc0 == 0x80 {
                self.character.push(byte);
                self.decode(out);
                return;
            }
            self.character.clear();
            self.emit("\u{fffd}".as_bytes(), out);
        }
        match self.state {
            State::Ground => self.ground(byte, out),
            State::Escape => self.escape(byte, out),
            State::Control => self.control(byte, out),
            State::Command | State::String => self.string(byte, out),
        }
    }

    fn ground(&mut self, byte: u8, out: &mut Vec<u8>) {
        match byte {
            0x1b => self.begin(State::Escape),
            // Enquiry asks the terminal to answer.
            0x05 => {}
            0x00..=0x7f => self.emit(&[byte], out),
            0xc2..=0xf4 => self.character.push(byte),
            _ => self.emit("\u{fffd}".as_bytes(), out),
        }
    }

    fn decode(&mut self, out: &mut Vec<u8>) {
        match std::str::from_utf8(&self.character) {
            Ok(text) => {
                // A terminal may read the controls above ASCII as sequences.
                if !text.chars().next().is_some_and(char::is_control) {
                    let bytes = std::mem::take(&mut self.character);
                    self.emit(&bytes, out);
                } else {
                    self.character.clear();
                }
            }
            Err(error) if error.error_len().is_none() => {}
            Err(_) => {
                self.character.clear();
                self.emit("\u{fffd}".as_bytes(), out);
            }
        }
    }

    fn begin(&mut self, state: State) {
        self.state = state;
        self.sequence.clear();
        self.sequence.push(0x1b);
        self.overflow = false;
        self.ending = false;
    }

    fn keep(&mut self, byte: u8) {
        if self.sequence.len() < MAX_SEQUENCE {
            self.sequence.push(byte);
        } else {
            self.overflow = true;
        }
    }

    /// A control inside a sequence acts at once; cancel ends the sequence.
    fn interrupted(&mut self, byte: u8, out: &mut Vec<u8>) -> bool {
        match byte {
            0x1b => self.begin(State::Escape),
            0x18 | 0x1a => self.state = State::Ground,
            0x05 => {}
            0x00..=0x1f => self.emit(&[byte], out),
            0x7f => {}
            0x80.. => self.state = State::Ground,
            _ => return false,
        }
        true
    }

    fn escape(&mut self, byte: u8, out: &mut Vec<u8>) {
        if self.interrupted(byte, out) {
            return;
        }
        let first = self.sequence.len() == 1;
        self.keep(byte);
        match byte {
            b'[' if first => self.state = State::Control,
            b']' if first => self.state = State::Command,
            b'P' | b'X' | b'^' | b'_' if first => self.state = State::String,
            0x20..=0x2f => {}
            _ => {
                self.state = State::Ground;
                // The old request for the terminal's identity.
                if first && byte == b'Z' || self.overflow {
                    return;
                }
                if first && byte == b'c' {
                    self.pixel_mouse = false;
                }
                let sequence = std::mem::take(&mut self.sequence);
                self.emit(&sequence, out);
            }
        }
    }

    fn control(&mut self, byte: u8, out: &mut Vec<u8>) {
        if self.interrupted(byte, out) {
            return;
        }
        self.keep(byte);
        if (0x40..=0x7e).contains(&byte) {
            self.state = State::Ground;
            if !self.overflow {
                let sequence = std::mem::take(&mut self.sequence);
                self.dispatch(sequence, out);
            }
        }
    }

    fn dispatch(&mut self, sequence: Vec<u8>, out: &mut Vec<u8>) {
        let body = &sequence[2..sequence.len() - 1];
        let last = sequence[sequence.len() - 1];
        let drop = match last {
            b'n' | b'c' | b't' | b'x' | b'i' => true,
            b'p' => body.contains(&b'$'),
            b'q' => body.first() == Some(&b'>'),
            b'u' => body.first() == Some(&b'?'),
            b'y' => body.contains(&b'*'),
            _ => false,
        };
        if drop {
            return;
        }
        if matches!(last, b'h' | b'l') && body.first() == Some(&b'?') {
            self.private_modes(&body[1..], last, out);
            return;
        }
        self.emit(&sequence, out);
    }

    fn private_modes(&mut self, body: &[u8], last: u8, out: &mut Vec<u8>) {
        let set = last == b'h';
        let mut kept = Vec::new();
        let mut synchronize = false;
        for mode in body.split(|byte| *byte == b';') {
            match mode {
                // Focus and resize reports are typed by the terminal itself.
                b"1004" | b"2048" => continue,
                b"1016" => self.pixel_mouse = set,
                b"2026" => synchronize = true,
                _ => {}
            }
            kept.push(mode);
        }
        if kept.is_empty() {
            return;
        }
        if synchronize && set && self.synchronized.is_none() {
            self.synchronized = Some(Vec::new());
        }
        let mut sequence = b"\x1b[?".to_vec();
        sequence.extend(kept.join(&b';'));
        sequence.push(last);
        self.emit(&sequence, out);
        if synchronize && !set {
            self.synchronized = None;
        }
    }

    fn string(&mut self, byte: u8, out: &mut Vec<u8>) {
        if self.ending {
            self.finish_string(out);
            if byte != b'\\' {
                self.begin(State::Escape);
                self.escape(byte, out);
            }
            return;
        }
        match byte {
            0x1b => self.ending = true,
            0x07 if self.state == State::Command => self.finish_string(out),
            0x18 | 0x1a => self.finish_string(out),
            _ => self.keep(byte),
        }
    }

    fn finish_string(&mut self, out: &mut Vec<u8>) {
        let command = self.state == State::Command;
        self.state = State::Ground;
        self.ending = false;
        if !command || self.overflow {
            return;
        }
        let body = &self.sequence[2..];
        let mut parts = body.split(|byte| *byte == b';');
        let draws = match parts.next().unwrap_or_default() {
            b"0" | b"1" | b"2" | b"7" | b"8" | b"104" | b"110" | b"111" | b"112" | b"133" => true,
            // Setting a color draws; asking for it is answered.
            b"4" | b"10" | b"11" | b"12" => !parts.any(|part| part == b"?"),
            _ => false,
        };
        if !draws {
            return;
        }
        let mut sequence = std::mem::take(&mut self.sequence);
        // The bytes of a character above ASCII stay, a lone control does not.
        let clean = String::from_utf8_lossy(&sequence[2..])
            .chars()
            .filter(|character| !character.is_control())
            .collect::<String>();
        sequence.truncate(2);
        sequence.extend_from_slice(clean.as_bytes());
        sequence.extend_from_slice(b"\x1b\\");
        self.emit(&sequence, out);
    }
}
