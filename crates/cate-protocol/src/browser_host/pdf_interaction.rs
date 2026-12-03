use super::{CLICK_PDF_LINK, COPY_PDF_TEXT, PDF_ORIGIN_BYTES, SELECT_PDF_TEXT};

const HEADER_BYTES: usize = 8 + PDF_ORIGIN_BYTES;
const POINT_BYTES: usize = 4;
pub const MAX_PDF_INTERACTION_PAYLOAD_BYTES: usize = HEADER_BYTES + 2 * POINT_BYTES;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PdfInteractionTarget {
    pub navigation: u64,
    pub origin: [u8; PDF_ORIGIN_BYTES],
}

impl PdfInteractionTarget {
    fn valid(self) -> bool {
        self.navigation != 0
            && self
                .origin
                .strip_prefix(b"cate-pdf://")
                .is_some_and(|nonce| {
                    nonce
                        .iter()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
                })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PdfInteractionRequest {
    Select {
        target: PdfInteractionTarget,
        start: (u16, u16),
        end: (u16, u16),
    },
    Copy {
        target: PdfInteractionTarget,
    },
    Click {
        target: PdfInteractionTarget,
        point: (u16, u16),
    },
}

impl PdfInteractionRequest {
    pub fn target(self) -> PdfInteractionTarget {
        match self {
            Self::Select { target, .. } | Self::Copy { target } | Self::Click { target, .. } => {
                target
            }
        }
    }

    pub fn payload_len(opcode: u8) -> Option<usize> {
        Some(match opcode {
            SELECT_PDF_TEXT => MAX_PDF_INTERACTION_PAYLOAD_BYTES,
            COPY_PDF_TEXT => HEADER_BYTES,
            CLICK_PDF_LINK => HEADER_BYTES + POINT_BYTES,
            _ => return None,
        })
    }

    /// Encode the opcode and exact payload for the private host.
    pub fn encoded(self) -> Option<Vec<u8>> {
        let target = self.target();
        if !target.valid() || matches!(self, Self::Select { start, end, .. } if start == end) {
            return None;
        }
        let opcode = match self {
            Self::Select { .. } => SELECT_PDF_TEXT,
            Self::Copy { .. } => COPY_PDF_TEXT,
            Self::Click { .. } => CLICK_PDF_LINK,
        };
        let mut bytes = Vec::with_capacity(1 + Self::payload_len(opcode)?);
        bytes.push(opcode);
        bytes.extend(target.navigation.to_be_bytes());
        bytes.extend(target.origin);
        let mut append = |(x, y): (u16, u16)| {
            bytes.extend(x.to_be_bytes());
            bytes.extend(y.to_be_bytes());
        };
        match self {
            Self::Select { start, end, .. } => {
                append(start);
                append(end);
            }
            Self::Copy { .. } => {}
            Self::Click { point, .. } => append(point),
        }
        Some(bytes)
    }

    pub fn decode(opcode: u8, payload: &[u8]) -> Option<Self> {
        if payload.len() != Self::payload_len(opcode)? {
            return None;
        }
        let target = PdfInteractionTarget {
            navigation: u64::from_be_bytes(payload[..8].try_into().ok()?),
            origin: payload[8..HEADER_BYTES].try_into().ok()?,
        };
        if !target.valid() {
            return None;
        }
        let point = |start: usize| {
            Some((
                u16::from_be_bytes(payload.get(start..start + 2)?.try_into().ok()?),
                u16::from_be_bytes(payload.get(start + 2..start + 4)?.try_into().ok()?),
            ))
        };
        Some(match opcode {
            SELECT_PDF_TEXT => {
                let start = point(HEADER_BYTES)?;
                let end = point(HEADER_BYTES + POINT_BYTES)?;
                if start == end {
                    return None;
                }
                Self::Select { target, start, end }
            }
            COPY_PDF_TEXT => Self::Copy { target },
            CLICK_PDF_LINK => Self::Click {
                target,
                point: point(HEADER_BYTES)?,
            },
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: PdfInteractionTarget = PdfInteractionTarget {
        navigation: 0x0102_0304_0506_0708,
        origin: *b"cate-pdf://0123456789abcdef0123456789abcdef",
    };

    #[test]
    fn pdf_interaction_requests_round_trip_exact_capture_and_coordinates() {
        for request in [
            PdfInteractionRequest::Select {
                target: TARGET,
                start: (0x1020, 0x3040),
                end: (0x5060, 0x7080),
            },
            PdfInteractionRequest::Copy { target: TARGET },
            PdfInteractionRequest::Click {
                target: TARGET,
                point: (0x1020, 0x3040),
            },
        ] {
            let bytes = request.encoded().unwrap();
            let (&opcode, payload) = bytes.split_first().unwrap();
            assert_eq!(
                PdfInteractionRequest::decode(opcode, payload),
                Some(request)
            );
            assert_eq!(&payload[..8], &TARGET.navigation.to_be_bytes());
            assert_eq!(&payload[8..HEADER_BYTES], &TARGET.origin);
            assert_eq!(
                PdfInteractionRequest::decode(opcode, &payload[..payload.len() - 1]),
                None
            );
        }
        let select = PdfInteractionRequest::Select {
            target: TARGET,
            start: (0x1020, 0x3040),
            end: (0x5060, 0x7080),
        }
        .encoded()
        .unwrap();
        assert_eq!(
            &select[1 + HEADER_BYTES..],
            &[0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80]
        );
    }

    #[test]
    fn pdf_interaction_rejects_bad_tokens_and_non_gestures() {
        let mut copy = PdfInteractionRequest::Copy { target: TARGET }
            .encoded()
            .unwrap();
        copy[1..9].fill(0);
        assert_eq!(
            PdfInteractionRequest::decode(COPY_PDF_TEXT, &copy[1..]),
            None
        );
        let mut copy = PdfInteractionRequest::Copy { target: TARGET }
            .encoded()
            .unwrap();
        *copy.last_mut().unwrap() = b'F';
        assert_eq!(
            PdfInteractionRequest::decode(COPY_PDF_TEXT, &copy[1..]),
            None
        );
        assert!(
            PdfInteractionRequest::Select {
                target: TARGET,
                start: (8, 8),
                end: (8, 8),
            }
            .encoded()
            .is_none()
        );
    }
}
