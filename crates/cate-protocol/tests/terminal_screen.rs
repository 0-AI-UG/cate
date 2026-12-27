use cate_model::EpochId;
use cate_protocol::terminal_screen::*;
fn frame() -> Frame {
    Frame {
        cursor: Cursor {
            viewport: 0,
            epoch: EpochId::new("epoch").unwrap(),
            terminal: 1,
            revision: 1,
        },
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
            palette: vec![[0, 0, 0]; 269],
            links: Vec::new(),
            title: String::new(),
            history_lines: 0,
            scrolled_lines: 0,
            selection_generation: 0,
            blocked: false,
            clipboard_requests_denied: 0,
        },
        cells: vec![Cell::default(); 12],
    }
}
fn delta(frame: &Frame) -> Delta {
    Delta {
        format: FORMAT,
        from: frame.cursor.clone(),
        to: Cursor {
            revision: frame.cursor.revision + 1,
            ..frame.cursor.clone()
        },
        scroll: 0,
        metadata: MetadataPatch::default(),
        patches: Vec::new(),
    }
}
#[test]
fn strict_packets_round_trip_and_reject_unknown_duplicate_and_oversized_data() {
    let f = frame();
    let packet = Packet::Snapshot(f.snapshot());
    let bytes = packet.encode().unwrap();
    assert_eq!(Packet::decode(&bytes).unwrap(), packet);
    let duplicate = String::from_utf8(bytes.clone())
        .unwrap()
        .replace("\"format\":4", "\"format\":4,\"format\":4");
    assert!(Packet::decode(duplicate.as_bytes()).is_err());
    let unknown = String::from_utf8(bytes)
        .unwrap()
        .replace("\"format\":4", "\"format\":4,\"unknown\":true");
    assert!(Packet::decode(unknown.as_bytes()).is_err());
    assert_eq!(
        Packet::decode(&vec![b' '; MAX_PACKET_BYTES + 1]),
        Err(ScreenError::Limit)
    );
    let mut bad = f.snapshot();
    bad.cells[0].count = u16::MAX;
    assert!(!bad.valid());
    assert!(Packet::Snapshot(bad).encode().is_err());
}
#[test]
fn structural_bounds_cover_dimensions_cells_metadata_palette_and_canonical_runs() {
    let f = frame();
    assert!(f.valid());
    for case in 0..15 {
        let mut bad = f.snapshot();
        match case {
            0 => bad.size.rows = 0,
            1 => bad.size.cols = 513,
            2 => bad.cursor.terminal = 0,
            3 => bad.metadata.caret.col = 4,
            4 => bad.metadata.palette.pop().map(|_| ()).unwrap(),
            5 => bad.metadata.modes = 1 << 24,
            6 => bad.metadata.title = "bad\n".into(),
            7 => bad.cells[0].cell.flags = 1 << 15,
            8 => bad.cells[0].cell.foreground = Color::Named(269),
            9 => bad.cells[0].cell.link = Some(0),
            10 => bad.cells[0].cell.text = "\x1b".into(),
            11 => bad.cells[0].cell.text = "a".repeat(66),
            12 => bad.metadata.history_lines = 1,
            13 => bad.metadata.scrolled_lines = u64::MAX,
            _ => {
                bad.cells[0].count = 6;
                bad.cells.push(bad.cells[0].clone());
            }
        }
        assert!(!bad.valid(), "case {case}");
    }
    let mut tab = f;
    tab.cells[0].text = "\t".into();
    assert!(tab.valid());
    assert!(
        expand(
            &[Run {
                count: 1,
                cell: Cell::default()
            }],
            MAX_CELLS + 1,
            0
        )
        .is_none()
    );
}
#[test]
fn scrolls_and_changed_ranges_apply_atomically_with_metadata_and_link_rebinding() {
    let mut f = frame();
    for (index, cell) in f.cells.iter_mut().enumerate() {
        cell.text = ((b'a' + index as u8) as char).to_string();
    }
    let mut d = delta(&f);
    d.scroll = 1;
    d.patches.push(Patch {
        start: 8,
        cells: vec![Run {
            count: 4,
            cell: Cell {
                text: "界".into(),
                flags: attributes::WIDE_CHAR,
                link: Some(0),
                ..Cell::default()
            },
        }],
    });
    d.metadata.links = Some(vec![Link {
        id: "x".into(),
        uri: "https://example.invalid/".into(),
    }]);
    let next = f.apply(&d).unwrap();
    assert_eq!(next.cells[..8], f.cells[4..]);
    assert_eq!(next.cells[8].text, "界");
    assert_eq!(next.metadata.links.len(), 1);
    for case in 0..8 {
        let mut bad = d.clone();
        match case {
            0 => bad.patches.push(Patch {
                start: 0,
                cells: vec![Run {
                    count: 1,
                    cell: Cell::default(),
                }],
            }),
            1 => bad.patches[0].start = 11,
            2 => bad.scroll = 3,
            3 => bad.to.terminal = 2,
            4 => bad.from.revision = 0,
            5 => bad.metadata.links = Some(Vec::new()),
            6 => bad.to.revision = bad.from.revision,
            _ => {
                bad.metadata.caret = Some(Caret {
                    row: 3,
                    col: 0,
                    shape: Shape::Block,
                    blinking: false,
                })
            }
        };
        assert!(f.apply(&bad).is_err());
        assert_eq!(f.cells[0].text, "a");
    }
    let mut down = f.clone();
    down.scroll(-1).unwrap();
    assert_eq!(down.cells[4..], f.cells[..8]);
    assert_eq!(down.cells[0], Cell::default());
    let mut broken = f;
    broken.cells.clear();
    assert_eq!(broken.scroll(1), Err(ScreenError::Invalid));
}
#[test]
fn blocked_state_and_denied_clipboard_count_cannot_roll_back() {
    let mut f = frame();
    f.metadata.blocked = true;
    f.metadata.clipboard_requests_denied = 4;
    let mut d = delta(&f);
    d.metadata.blocked = Some(false);
    assert_eq!(f.apply(&d), Err(ScreenError::Invalid));
    d.metadata.blocked = None;
    d.metadata.clipboard_requests_denied = Some(3);
    assert_eq!(f.apply(&d), Err(ScreenError::Invalid));
}

#[test]
fn binary_codec_preserves_rich_snapshots_and_all_scalar_boundaries() {
    let mut f = frame();
    f.cursor.epoch = EpochId::new("e".repeat(128)).unwrap();
    f.cursor.terminal = u64::MAX;
    f.cursor.revision = u64::MAX;
    f.metadata.clipboard_requests_denied = u64::MAX;
    f.size.pixel_width = u16::MAX;
    f.size.pixel_height = u16::MAX;
    f.metadata.links = vec![Link {
        id: "one".into(),
        uri: "https://example.invalid/π".into(),
    }];
    f.metadata.title = "unicode π".into();
    f.metadata.modes = MODE_FLAGS;
    f.cells[0] = Cell {
        text: "e\u{301}".into(),
        foreground: Color::Rgb([255, 0, 128]),
        background: Color::Indexed(255),
        underline: Some(Color::Named(268)),
        flags: CELL_FLAGS,
        link: Some(0),
    };
    for shape in [
        Shape::Block,
        Shape::Underline,
        Shape::Beam,
        Shape::HollowBlock,
        Shape::Hidden,
    ] {
        f.metadata.caret.shape = shape;
        f.metadata.caret.blinking = true;
        let packet = Packet::Snapshot(f.snapshot());
        let binary = packet.encode_binary().unwrap();
        assert_eq!(Packet::decode_binary(&binary).unwrap(), packet);
        assert!(binary.len() < packet.encode().unwrap().len());
        for cut in 0..binary.len() {
            assert!(Packet::decode_binary(&binary[..cut]).is_err(), "cut {cut}");
        }
    }
}
#[test]
fn binary_golden_delta_has_one_absolute_scope_and_refuses_noncanonical_or_ambiguous_forms() {
    let mut f = frame();
    f.cursor.epoch = EpochId::new("e").unwrap();
    f.cursor.revision = 0;
    let mut d = delta(&f);
    d.to.revision = 1;
    let packet = Packet::Delta(d);
    let golden = b"CTS\x04\x01\x01e\x01\x00\x00\x01\x00\x00\x00\x00";
    assert_eq!(packet.encode_binary().unwrap(), golden);
    assert_eq!(Packet::decode_binary(golden).unwrap(), packet);
    for scroll in [-255, -128, -1, 0, 1, 127, 255] {
        let mut edge = packet.clone();
        let Packet::Delta(delta) = &mut edge else {
            unreachable!()
        };
        delta.scroll = scroll;
        delta.from.revision = u64::MAX - 1;
        delta.to.revision = u64::MAX;
        assert_eq!(
            Packet::decode_binary(&edge.encode_binary().unwrap()).unwrap(),
            edge
        );
    }

    let mut invalid = Vec::new();
    let mut changed = golden.to_vec();
    changed[3] = 1;
    invalid.push(changed);
    let mut changed = golden.to_vec();
    changed[4] = 2;
    invalid.push(changed);
    let mut changed = golden.to_vec();
    changed[6] = 255;
    invalid.push(changed);
    let mut changed = golden.to_vec();
    changed[7] = 0;
    invalid.push(changed);
    let mut changed = golden.to_vec();
    changed[10] = 0;
    invalid.push(changed);
    let mut changed = golden.to_vec();
    changed.push(0);
    invalid.push(changed);
    let mut overlong = golden[..5].to_vec();
    overlong.extend([0x81, 0]);
    overlong.extend(&golden[6..]);
    invalid.push(overlong);
    let mut overflow = golden[..7].to_vec();
    overflow.extend([255; 9]);
    overflow.push(2);
    overflow.extend(&golden[8..]);
    invalid.push(overflow);
    let mut bad_bool = golden[..13].to_vec();
    bad_bool.extend([1, 0, 0, 0, 2, 0]);
    invalid.push(bad_bool);
    let mut too_many = golden[..14].to_vec();
    too_many.extend([0x81, 0x80, 1]);
    invalid.push(too_many);
    for bytes in invalid {
        assert!(Packet::decode_binary(&bytes).is_err(), "bytes {bytes:?}");
    }
    let mut cell = golden[..14].to_vec();
    cell.extend([1, 0, 1, 1, 0, 1, b'x']);
    assert!(Packet::decode_binary(&cell).is_ok());
    let mut unknown_mask = cell.clone();
    unknown_mask[18] = 32;
    assert!(Packet::decode_binary(&unknown_mask).is_err());
    let mut explicit_default = cell.clone();
    explicit_default[18] = 1;
    explicit_default.extend([0, 0x80, 2]);
    assert!(Packet::decode_binary(&explicit_default).is_err());
    assert!(Packet::decode_binary(&vec![0; MAX_PACKET_BYTES + 1]).is_err());
}
#[test]
fn binary_delta_all_metadata_fields_signed_scroll_and_encoding_choice_reconstruct_exactly() {
    let f = frame();
    let mut next = f.clone();
    next.cursor.revision = 100;
    next.scroll(-1).unwrap();
    next.metadata.caret = Caret {
        row: 2,
        col: 3,
        shape: Shape::Beam,
        blinking: true,
    };
    next.metadata.title = "next".into();
    next.metadata.modes = MODE_FLAGS;
    next.metadata.palette.fill([1, 2, 3]);
    next.metadata.links = vec![Link {
        id: "x".into(),
        uri: "file:///opaque".into(),
    }];
    next.metadata.history_lines = 4096;
    next.metadata.scrolled_lines = 4096;
    next.metadata.selection_generation = 3;
    next.metadata.blocked = true;
    next.metadata.clipboard_requests_denied = u64::MAX;
    next.cells[0] = Cell {
        text: "x".into(),
        link: Some(0),
        ..Cell::default()
    };
    let d = Delta {
        format: FORMAT,
        from: f.cursor.clone(),
        to: next.cursor.clone(),
        scroll: -1,
        metadata: MetadataPatch::between(&f.metadata, &next.metadata),
        patches: vec![Patch {
            start: 0,
            cells: compress(&next.cells[..4]),
        }],
    };
    for encoding in [ScreenEncoding::Json, ScreenEncoding::Binary] {
        let decoded = encoding
            .decode(&encoding.encode(&Packet::Delta(d.clone())).unwrap())
            .unwrap();
        let Packet::Delta(decoded) = decoded else {
            panic!("delta changed kind")
        };
        assert_eq!(f.apply(&decoded).unwrap(), next);
    }
}
#[test]
fn binary_decoder_mutation_corpus_never_panics_and_accepts_only_canonical_records() {
    let valid = Packet::Snapshot(frame().snapshot())
        .encode_binary()
        .unwrap();
    let mut state = 31u64;
    for index in 0..2000 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let mut bytes = if index % 2 == 0 {
            valid.clone()
        } else {
            vec![0; (state as usize) % 512]
        };
        if !bytes.is_empty() {
            let position = (state as usize) % bytes.len();
            bytes[position] ^= (state >> 32) as u8;
        }
        let result = std::panic::catch_unwind(|| Packet::decode_binary(&bytes))
            .expect("bounded decoder must not panic");
        if let Ok(packet) = result {
            assert_eq!(packet.encode_binary().unwrap(), bytes);
        }
    }
}

#[test]
fn history_offsets_bind_format_four_frames_and_cannot_cross_delta_baselines() {
    let mut f = frame();
    f.metadata.history_lines = MAX_HISTORY_OFFSET;
    f.metadata.scrolled_lines = u64::from(MAX_HISTORY_OFFSET);
    f.cursor.viewport = MAX_HISTORY_OFFSET;
    assert!(f.valid());
    let p = Packet::Snapshot(f.snapshot());
    let encoded = p.encode_binary().unwrap();
    assert_eq!(&encoded[..4], b"CTS\x04");
    assert_eq!(Packet::decode_binary(&encoded).unwrap(), p);
    let mut old = encoded.clone();
    old[3] = 2;
    assert!(Packet::decode_binary(&old).is_err());
    f.cursor.viewport = MAX_HISTORY_OFFSET + 1;
    assert!(!f.valid());
    assert!(!f.snapshot().valid());
    f.cursor.viewport = MAX_HISTORY_OFFSET;
    let mut d = delta(&f);
    d.to.viewport = MAX_HISTORY_OFFSET + 1;
    assert!(!d.valid_header());
    // Scrolled-back lines move away from the live screen as output arrives.
    d.from.viewport = MAX_HISTORY_OFFSET - 1;
    d.to.viewport = MAX_HISTORY_OFFSET;
    d.metadata.history_lines = Some(MAX_HISTORY_OFFSET);
    let moved = Packet::Delta(d);
    assert_eq!(
        Packet::decode_binary(&moved.encode_binary().unwrap()).unwrap(),
        moved
    );
    let mut request = cate_protocol::screen_rpc::ScreenNext {
        viewer: 1,
        told: Default::default(),
        view: 1,
        terminal: 1,
        history_offset: MAX_HISTORY_OFFSET,
        measured_at: None,
        after: Some(f.cursor.clone()),
        hidden: false,
        vt: None,
    };
    assert!(request.valid());
    request.history_offset = MAX_HISTORY_OFFSET + 1;
    assert!(!request.valid());
    request.history_offset = 4;
    assert!(request.valid());
    request.history_offset = 0;
    assert!(!request.valid());
}
