//! What a program in a terminal declares about itself: the Program Status
//! Protocol (OSC 7501), `state=working:app=codex:…`. Some programs declare only
//! to a terminal that answers their question whether it listens (`?`).

use cate_model::AgentDeclaredState;

const START: &[u8] = b"\x1b]7501;";
pub(super) const REPLY: &str =
    "\x1b]7501;?:states=idle,working,blocked,done,error:kinds=permission,question,auth\x1b\\";
/// A longer report is none.
const MAX_REPORT: usize = 1024;
/// Reports kept until they are read; the last ones say what holds.
const MAX_KEPT: usize = 16;

/// Finds the reports in a terminal's output, however it is cut.
#[derive(Default)]
pub(super) struct ProgramStatus {
    /// A report as far as it came, with its start.
    part: Vec<u8>,
    said: Vec<(String, AgentDeclaredState)>,
}

impl ProgramStatus {
    /// How often a program asked whether anyone listens.
    pub(super) fn feed(&mut self, bytes: &[u8]) -> usize {
        let mut asked = 0;
        for &byte in bytes {
            if self.part.len() < START.len() {
                if START[self.part.len()] != byte {
                    self.part.clear();
                }
                if START[self.part.len()] == byte {
                    self.part.push(byte);
                }
                continue;
            }
            let report = match byte {
                b'\x07' => &self.part[START.len()..],
                b'\\' if self.part.ends_with(b"\x1b") => {
                    &self.part[START.len()..self.part.len() - 1]
                }
                _ if self.part.len() < MAX_REPORT => {
                    self.part.push(byte);
                    continue;
                }
                _ => b"",
            };
            match std::str::from_utf8(report) {
                Ok("?") => asked += 1,
                Ok(report) => {
                    if let Some(said) = parse(report) {
                        if self.said.len() == MAX_KEPT {
                            self.said.remove(0);
                        }
                        self.said.push(said);
                    }
                }
                Err(_) => {}
            }
            self.part.clear();
        }
        asked
    }

    pub(super) fn take(&mut self) -> Vec<(String, AgentDeclaredState)> {
        std::mem::take(&mut self.said)
    }
}

/// A program's own status and its name. A job of the program's has an `id`.
fn parse(report: &str) -> Option<(String, AgentDeclaredState)> {
    let (mut state, mut app) = (None, None);
    for field in report.split(':') {
        match field.split_once('=').unwrap_or((field, "")) {
            ("id", _) => return None,
            ("state", said) => state = Some(said),
            ("app", said) => app = Some(said),
            _ => {}
        }
    }
    let state = match state? {
        "idle" => AgentDeclaredState::Idle,
        "working" => AgentDeclaredState::Working,
        "blocked" => AgentDeclaredState::Blocked,
        "done" => AgentDeclaredState::Done,
        "error" => AgentDeclaredState::Error,
        _ => return None,
    };
    Some((app?.to_owned(), state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_are_read_however_the_output_is_cut() {
        let output = b"a\x1b]0;title\x07\x1b]7501;state=working:app=codex\x1b\\b\x1b]7501;?\x07\
            \x1b\x1b]7501;state=idle:app=pi:id=job\x07\x1b]7501;state=done:app=pi\x07";
        for size in [1, 5, output.len()] {
            let mut status = ProgramStatus::default();
            let asked: usize = output.chunks(size).map(|part| status.feed(part)).sum();
            assert_eq!(asked, 1);
            assert_eq!(
                status.take(),
                [
                    ("codex".to_owned(), AgentDeclaredState::Working),
                    ("pi".to_owned(), AgentDeclaredState::Done),
                ]
            );
            assert!(status.take().is_empty());
        }
    }
}
