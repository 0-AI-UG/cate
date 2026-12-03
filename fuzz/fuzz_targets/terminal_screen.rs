#![no_main]

use cate_client::ScreenProjection;
use cate_protocol::terminal_screen::{
    Caret, Cell, Delta, FORMAT, Frame, MAX_PACKET_BYTES, Metadata, MetadataPatch, Packet, Patch,
    Run, ScreenEncoding, ScreenError, Shape, Size,
};
use libfuzzer_sys::fuzz_target;

fn check_delta(delta: Delta) {
    // Wire deltas are validated without the receiver's grid, so give their
    // cursor a small matching frame and exercise its state-dependent checks.
    let base = Frame {
        cursor: delta.from.clone(),
        size: Size {
            rows: 3,
            cols: 4,
            pixel_width: 32,
            pixel_height: 48,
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
            links: Vec::new(),
            title: String::new(),
            history_lines: delta.from.viewport,
            blocked: false,
            clipboard_requests_denied: 0,
        },
        cells: vec![Cell::default(); 12],
    };
    let mut projection = ScreenProjection::default();
    let attachment = projection
        .attach(base.cursor.epoch.clone(), base.cursor.terminal)
        .unwrap();
    assert!(
        projection
            .install(attachment, Packet::Snapshot(base.snapshot()))
            .unwrap()
    );

    let patch = |start| Patch {
        start,
        cells: vec![Run {
            count: 1,
            cell: Cell {
                text: "A".into(),
                ..Cell::default()
            },
        }],
    };
    // The second patch passes wire validation, then overruns this frame
    // after the first patch and metadata changes have been applied to the copy.
    let rejected = Delta {
        format: FORMAT,
        from: delta.from.clone(),
        to: delta.to.clone(),
        scroll: 0,
        metadata: MetadataPatch {
            title: Some("rejected update".into()),
            ..MetadataPatch::default()
        },
        patches: vec![patch(0), patch(base.cells.len() as u16)],
    };
    assert!(rejected.valid_header());
    assert_eq!(
        projection.install(attachment, Packet::Delta(rejected)),
        Err(ScreenError::Invalid)
    );
    assert_eq!(projection.frame(), Some(&base));

    let expected = base.apply(&delta);
    let result = projection.install(attachment, Packet::Delta(delta));
    match expected {
        Ok(frame) => {
            assert_eq!(result, Ok(true));
            assert!(frame.valid());
            assert_eq!(projection.frame(), Some(&frame));
        }
        Err(error) => {
            assert_eq!(result, Err(error));
            assert_eq!(projection.frame(), Some(&base));
        }
    }
}

fuzz_target!(|bytes: &[u8]| {
    for encoding in [ScreenEncoding::Json, ScreenEncoding::Binary] {
        if bytes.len() > MAX_PACKET_BYTES {
            assert_eq!(encoding.decode(bytes), Err(ScreenError::Limit));
            continue;
        }
        let Ok(packet) = encoding.decode(bytes) else {
            continue;
        };
        for output in [ScreenEncoding::Json, ScreenEncoding::Binary] {
            match output.encode(&packet) {
                Ok(encoded) => {
                    assert!(encoded.len() <= MAX_PACKET_BYTES);
                    assert_eq!(output.decode(&encoded).unwrap(), packet);
                    if encoding == ScreenEncoding::Binary && output == encoding {
                        assert_eq!(encoded, bytes);
                    }
                }
                // Re-encoding may exceed the same wire byte limit.
                Err(ScreenError::Limit) => {}
                Err(error) => panic!("decoded {encoding:?}, then {output:?} refused it: {error:?}"),
            }
        }
        match packet {
            Packet::Snapshot(snapshot) => {
                let frame = Frame::from_snapshot(snapshot.clone()).unwrap();
                assert!(frame.valid());
                assert_eq!(frame.snapshot(), snapshot);
            }
            Packet::Delta(delta) => check_delta(delta),
        }
    }
});
