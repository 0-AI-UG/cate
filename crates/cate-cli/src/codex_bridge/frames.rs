//! The few WebSocket rules (RFC 6455) the bridge needs: one direction of a
//! connection split into its opening and its frames, and a client's frames
//! written. Nothing is compressed.

pub const TEXT: u8 = 1;
pub const CLOSE: u8 = 8;
pub const PING: u8 = 9;
pub const PONG: u8 = 10;
/// Far above any message of Codex; a longer one is a broken stream.
const MAX_FRAME: u64 = 1 << 30;

/// A piece of the stream, each with its bytes as they came.
#[derive(Debug)]
pub enum Part {
    /// The HTTP request or response that opens the connection.
    Head(Vec<u8>),
    /// A frame that does not end its message.
    Fragment(Vec<u8>),
    /// The last frame of a message, with the whole message's text.
    Message { raw: Vec<u8>, text: String },
    Control {
        raw: Vec<u8>,
        opcode: u8,
        payload: Vec<u8>,
    },
}

#[derive(Debug)]
pub struct TooLong;

#[derive(Default)]
pub struct Frames {
    bytes: Vec<u8>,
    /// Where the next frame starts in `bytes`.
    at: usize,
    message: Vec<u8>,
    opened: bool,
}

impl Frames {
    pub fn push(&mut self, chunk: &[u8]) {
        self.bytes.drain(..self.at);
        self.at = 0;
        // A long message does not keep its room once it is through.
        if self.bytes.capacity() > 1 << 20 && self.bytes.len() + chunk.len() < 1 << 16 {
            self.bytes.shrink_to(1 << 16);
        }
        self.bytes.extend_from_slice(chunk);
    }

    /// The next whole piece; none until more bytes are pushed.
    pub fn next(&mut self) -> Result<Option<Part>, TooLong> {
        let bytes = &self.bytes[self.at..];
        if !self.opened {
            let Some(end) = bytes.windows(4).position(|four| four == b"\r\n\r\n") else {
                return Ok(None);
            };
            let head = bytes[..end + 4].to_vec();
            self.opened = true;
            self.at += head.len();
            return Ok(Some(Part::Head(head)));
        }
        if bytes.len() < 2 {
            return Ok(None);
        }
        let masked = bytes[1] & 128 != 0;
        let short = bytes[1] & 127;
        let start = 2 + match short {
            126 => 2,
            127 => 8,
            _ => 0,
        };
        if bytes.len() < start {
            return Ok(None);
        }
        let size = match short {
            126 => u64::from(u16::from_be_bytes([bytes[2], bytes[3]])),
            127 => u64::from_be_bytes(bytes[2..10].try_into().expect("eight bytes")),
            short => u64::from(short),
        };
        if size > MAX_FRAME {
            return Err(TooLong);
        }
        let from = start + if masked { 4 } else { 0 };
        let end = from + size as usize;
        if bytes.len() < end {
            return Ok(None);
        }
        let raw = bytes[..end].to_vec();
        let mut payload = raw[from..].to_vec();
        if masked {
            mask(
                &mut payload,
                raw[start..from].try_into().expect("four bytes"),
            );
        }
        self.at += end;
        let opcode = raw[0] & 15;
        if opcode >= CLOSE {
            return Ok(Some(Part::Control {
                raw,
                opcode,
                payload,
            }));
        }
        if self.message.is_empty() {
            self.message = payload;
        } else {
            self.message.extend_from_slice(&payload);
        }
        if raw[0] & 128 == 0 {
            return Ok(Some(Part::Fragment(raw)));
        }
        let message = std::mem::take(&mut self.message);
        let text = String::from_utf8(message)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
        Ok(Some(Part::Message { raw, text }))
    }
}

fn mask(payload: &mut [u8], key: [u8; 4]) {
    for (at, byte) in payload.iter_mut().enumerate() {
        *byte ^= key[at & 3];
    }
}

/// One whole message as a client sends it: a single masked frame.
pub fn client_frame(opcode: u8, payload: &[u8], key: [u8; 4]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(128 | opcode);
    match payload.len() {
        short @ 0..=125 => frame.push(128 | short as u8),
        medium @ 126..=0xffff => {
            frame.push(128 | 126);
            frame.extend_from_slice(&(medium as u16).to_be_bytes());
        }
        long => {
            frame.push(128 | 127);
            frame.extend_from_slice(&(long as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(&key);
    let from = frame.len();
    frame.extend_from_slice(payload);
    mask(&mut frame[from..], key);
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &[u8] = b"GET / HTTP/1.1\r\nUpgrade: websocket\r\n\r\n";

    fn read(stream: &[u8], step: usize) -> Vec<Part> {
        let mut frames = Frames::default();
        let mut parts = Vec::new();
        for chunk in stream.chunks(step) {
            frames.push(chunk);
            while let Some(part) = frames.next().unwrap() {
                parts.push(part);
            }
        }
        parts
    }

    fn texts(parts: &[Part]) -> Vec<&str> {
        parts
            .iter()
            .filter_map(|part| match part {
                Part::Message { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn raw(parts: &[Part]) -> Vec<u8> {
        parts
            .iter()
            .flat_map(|part| match part {
                Part::Head(raw)
                | Part::Fragment(raw)
                | Part::Message { raw, .. }
                | Part::Control { raw, .. } => raw.clone(),
            })
            .collect()
    }

    #[test]
    fn frames_split_at_any_byte_are_read_whole_and_pass_as_they_came() {
        let medium = "m".repeat(300);
        let long = "l".repeat(70_000);
        let mut stream = HEAD.to_vec();
        for text in ["short", &medium, &long] {
            stream.extend(client_frame(TEXT, text.as_bytes(), [1, 2, 3, 4]));
        }
        for step in [1, 7, 4096, stream.len()] {
            let parts = read(&stream, step);
            assert_eq!(texts(&parts), ["short", &medium, &long], "step {step}");
            assert_eq!(raw(&parts), stream, "step {step}");
        }
    }

    #[test]
    fn fragments_are_one_message_and_a_ping_between_them_is_its_own() {
        let mut stream = HEAD.to_vec();
        stream.extend([0x01, 3, b'o', b'n', b'e']);
        stream.extend([0x89, 1, b'?']);
        stream.extend([0x80, 3, b't', b'w', b'o']);
        let parts = read(&stream, 1);
        assert_eq!(texts(&parts), ["onetwo"]);
        assert!(
            matches!(&parts[2], Part::Control { opcode: PING, payload, .. } if payload == b"?")
        );
        assert_eq!(raw(&parts), stream);
    }

    #[test]
    fn a_frame_too_long_to_be_real_ends_the_stream() {
        let mut frames = Frames::default();
        frames.push(HEAD);
        frames.next().unwrap();
        frames.push(&[0x81, 127, 0xff, 0, 0, 0, 0, 0, 0, 0]);
        assert!(frames.next().is_err());
    }
}
