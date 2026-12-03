use bytes::Bytes;
use cate_protocol::{Message, Reply, RpcError, RpcErrorCode, VersionInfo};
use cate_transport::{Decoder, Frame, FrameError, encode};

fn wire(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![kind];
    bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

#[test]
fn cancel_has_a_stable_wire_representation() {
    let expected = b"\x01\x00\x00\x00\x18{\"type\":\"cancel\",\"id\":7}";
    assert_eq!(
        encode(&Frame::Control(Message::Cancel { id: 7 }))
            .unwrap()
            .as_ref(),
        expected
    );
    let mut decoder = Decoder::default();
    assert_eq!(
        decoder.push(expected).unwrap(),
        (
            expected.len(),
            Some(Frame::Control(Message::Cancel { id: 7 }))
        )
    );
    decoder.finish().unwrap();
}

#[test]
fn all_envelopes_survive_every_fragment_boundary() {
    let frames = [
        Frame::Control(Message::Hello {
            version: VersionInfo::default().into(),
        }),
        Frame::Control(Message::Request {
            id: u64::MAX,
            method: "version".into(),
            params: serde_json::json!({"text": "こんにちは"}),
        }),
        Frame::Control(Message::Response {
            id: 1,
            reply: Reply::Ok(serde_json::json!({"revision": 42})),
        }),
        Frame::Control(Message::Response {
            id: 2,
            reply: Reply::Error(RpcError {
                code: RpcErrorCode::Gone,
                message: "removed session".into(),
            }),
        }),
        Frame::Binary(Bytes::from_static(b"\x00\xff\x01\n\r")),
        Frame::Binary(Bytes::new()),
    ];
    for frame in frames {
        let encoded = encode(&frame).unwrap();
        for split in 0..=encoded.len() {
            let mut decoder = Decoder::default();
            let (used, first) = decoder.push(&encoded[..split]).unwrap();
            assert_eq!(used, split);
            let (used, second) = decoder.push(&encoded[split..]).unwrap();
            assert_eq!(used, encoded.len() - split);
            assert_eq!(first.or(second), Some(frame.clone()));
            decoder.finish().unwrap();
        }
    }
}

#[test]
fn coalesced_frames_stop_at_each_boundary() {
    let frames = [
        Frame::Binary(Bytes::new()),
        Frame::Control(Message::Cancel { id: 9 }),
        Frame::Binary(Bytes::from_static(b"data")),
    ];
    let mut input = Vec::new();
    for frame in &frames {
        input.extend_from_slice(&encode(frame).unwrap());
    }
    let mut decoder = Decoder::default();
    let mut remaining = input.as_slice();
    for frame in frames {
        let (used, decoded) = decoder.push(remaining).unwrap();
        assert!(used > 0);
        assert_eq!(decoded, Some(frame));
        remaining = &remaining[used..];
    }
    assert!(remaining.is_empty());
    decoder.finish().unwrap();
}

#[test]
fn one_byte_reads_and_all_partial_eof_positions() {
    let expected = Frame::Control(Message::Cancel { id: 7 });
    let encoded = encode(&expected).unwrap();
    for end in 1..encoded.len() {
        let mut decoder = Decoder::default();
        for byte in &encoded[..end] {
            assert_eq!(decoder.push(&[*byte]).unwrap(), (1, None));
        }
        assert_eq!(decoder.finish(), Err(FrameError::Truncated));
        assert_eq!(decoder.push(&encoded), Err(FrameError::Failed));
    }
    let mut decoder = Decoder::default();
    for (index, byte) in encoded.iter().enumerate() {
        let (_, frame) = decoder.push(&[*byte]).unwrap();
        assert_eq!(
            frame,
            (index + 1 == encoded.len()).then(|| expected.clone())
        );
    }
    decoder.finish().unwrap();
}

#[test]
fn rejects_untrusted_headers_before_receiving_payload() {
    for (header, error) in [
        ([0, 0, 0, 0, 0], FrameError::UnknownKind),
        ([255, 0, 0, 0, 0], FrameError::UnknownKind),
        ([1, 0, 16, 0, 1], FrameError::TooLarge),
        ([2, 0, 128, 0, 1], FrameError::TooLarge),
        ([2, 255, 255, 255, 255], FrameError::TooLarge),
    ] {
        let mut decoder = Decoder::default();
        assert_eq!(decoder.push(&header), Err(error));
        assert_eq!(decoder.push(&wire(2, b"valid")), Err(FrameError::Failed));
        assert_eq!(decoder.finish(), Err(FrameError::Failed));
    }
}

#[test]
fn rejects_invalid_control_and_never_resynchronizes() {
    for payload in [
        b"".as_slice(),
        b"\xff",
        b"null",
        b"{}",
        b"{",
        br#"{"type":"unknown"}"#,
        br#"{"type":"cancel","id":-1}"#,
        br#"{"type":"cancel","id":1,"extra":true}"#,
        br#"{"type":"cancel","id":1,"id":2}"#,
        br#"{"type":"cancel","id":1} {}"#,
    ] {
        let mut decoder = Decoder::default();
        assert_eq!(
            decoder.push(&wire(1, payload)),
            Err(FrameError::InvalidControl)
        );
        assert_eq!(decoder.push(&wire(2, b"valid")), Err(FrameError::Failed));
    }
}

#[test]
fn binary_limit_is_inclusive_in_both_directions() {
    let frame = Frame::Binary(Bytes::from(vec![42; 8 * 1024 * 1024]));
    let encoded = encode(&frame).unwrap();
    let mut decoder = Decoder::default();
    assert_eq!(
        decoder.push(&encoded).unwrap(),
        (encoded.len(), Some(frame))
    );
    decoder.finish().unwrap();
    assert_eq!(
        encode(&Frame::Binary(Bytes::from(vec![0; 8 * 1024 * 1024 + 1]))),
        Err(FrameError::TooLarge)
    );
    let message = Frame::Control(Message::Request {
        id: 1,
        method: "large".into(),
        params: serde_json::json!("x".repeat(1024 * 1024)),
    });
    assert_eq!(encode(&message), Err(FrameError::TooLarge));
}

#[test]
fn nested_duplicate_control_members_are_terminal_before_typed_dispatch() {
    for payload in [
        br#"{"type":"request","id":1,"method":"document.poll","params":{"subscription":1,"after":0,"after":7}}"#.as_slice(),
        br#"{"type":"request","id":1,"method":"document.poll","params":{"subscription":1,"after":0,"\u0061fter":7}}"#,
        br#"{"type":"response","id":1,"reply":{"status":"ok","value":[{"nested":{"value":1,"value":2}}]}}"#,
    ] {
        let mut decoder = Decoder::default();
        assert_eq!(decoder.push(&wire(1, payload)), Err(FrameError::InvalidControl));
        assert_eq!(decoder.push(&wire(1, br#"{"type":"cancel","id":2}"#)), Err(FrameError::Failed));
    }
}
