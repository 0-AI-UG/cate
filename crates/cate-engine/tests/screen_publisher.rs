use cate_client::ScreenProjection;
use cate_engine::ScreenPublisher;
use cate_model::EpochId;
use cate_protocol::terminal_screen::*;
fn frame(rows: u16, cols: u16) -> Frame {
    Frame {
        cursor: Cursor {
            viewport: 0,
            epoch: EpochId::new("epoch").unwrap(),
            terminal: 1,
            revision: 1,
        },
        size: Size {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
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
        cells: vec![Cell::default(); usize::from(rows) * usize::from(cols)],
    }
}
fn deliver(
    p: &mut ScreenPublisher,
    f: &Frame,
    projection: &mut ScreenProjection,
    a: cate_client::ScreenAttachment,
) -> Packet {
    let packet = p.prepare(f.clone()).unwrap().unwrap().clone();
    let encoded = p.encoding().encode(&packet).unwrap();
    projection
        .install(a, p.encoding().decode(&encoded).unwrap())
        .unwrap();
    assert_eq!(projection.frame(), Some(f));
    p.acknowledge(&f.cursor).unwrap();
    packet
}
#[test]
fn one_retained_packet_requires_ack_before_coalescing_and_wrong_ack_cannot_advance() {
    let mut p = ScreenPublisher::default();
    let f = frame(4, 10);
    let first = p.prepare(f.clone()).unwrap().unwrap().clone();
    let mut newer = f.clone();
    newer.cursor.revision = 100;
    newer.cells[0].text = "new".into();
    assert_eq!(p.prepare(newer.clone()).unwrap().unwrap(), &first);
    assert_eq!(p.acknowledge(&newer.cursor), Err(ScreenError::BaseMismatch));
    assert!(p.acknowledge(&f.cursor).unwrap());
    assert!(!p.acknowledge(&f.cursor).unwrap());
    let packet = p.prepare(newer.clone()).unwrap().unwrap().clone();
    match packet {
        Packet::Delta(d) => assert_eq!(f.apply(&d).unwrap(), newer),
        Packet::Snapshot(s) => assert_eq!(Frame::from_snapshot(s).unwrap(), newer),
    }
    p.acknowledge(&newer.cursor).unwrap();
    assert!(p.prepare(newer.clone()).unwrap().is_none());
    let mut conflicting = newer;
    conflicting.cells[0].text = "conflict".into();
    assert_eq!(p.prepare(conflicting), Err(ScreenError::Conflict));
    p.reset();
    assert!(p.pending().is_none());
}
#[test]
fn scroll_updates_and_resize_snapshots_reconstruct_exact_cells_through_the_pure_client() {
    let mut p = ScreenPublisher::default();
    let mut projection = ScreenProjection::default();
    let mut f = frame(24, 80);
    for (row, cells) in f.cells.chunks_mut(80).enumerate() {
        for c in cells {
            c.text = char::from(b'A' + row as u8).to_string();
        }
    }
    let a = projection.attach(f.cursor.epoch.clone(), 1).unwrap();
    deliver(&mut p, &f, &mut projection, a);
    let mut up = f.clone();
    up.cursor.revision += 1;
    up.scroll(1).unwrap();
    up.cells[23 * 80..].fill(Cell {
        text: "Z".into(),
        ..Cell::default()
    });
    let packet = deliver(&mut p, &up, &mut projection, a);
    let Packet::Delta(d) = packet else {
        panic!("scroll must be compact")
    };
    assert_eq!(d.scroll, 1);
    assert!(
        d.patches
            .iter()
            .map(|p| p.cells.iter().map(|r| usize::from(r.count)).sum::<usize>())
            .sum::<usize>()
            <= 80
    );
    let mut down = up.clone();
    down.cursor.revision += 1;
    down.scroll(-2).unwrap();
    deliver(&mut p, &down, &mut projection, a);
    let mut resized = frame(10, 40);
    resized.cursor.revision = 100;
    assert!(matches!(
        deliver(&mut p, &resized, &mut projection, a),
        Packet::Snapshot(_)
    ));
    // Sparse patches become larger than a compressed blank snapshot when an
    // alternating old grid is cleared. Exercise the measured-size fallback.
    let mut pattern = frame(10, 40);
    pattern.cursor.revision = 200;
    for (index, cell) in pattern.cells.iter_mut().enumerate() {
        if index % 2 == 0 {
            cell.text = "A".into();
        }
    }
    p.reset();
    let attachment = projection.attach(pattern.cursor.epoch.clone(), 1).unwrap();
    deliver(&mut p, &pattern, &mut projection, attachment);
    let mut cleared = pattern;
    cleared.cursor.revision += 1;
    cleared.cells.fill(Cell::default());
    assert!(matches!(
        deliver(&mut p, &cleared, &mut projection, attachment),
        Packet::Snapshot(_)
    ));
}
#[test]
fn deterministic_edits_scrolls_metadata_and_dense_redraws_never_exceed_snapshot_size() {
    let mut p = ScreenPublisher::default();
    let mut projection = ScreenProjection::default();
    let mut f = frame(8, 16);
    let a = projection.attach(f.cursor.epoch.clone(), 1).unwrap();
    deliver(&mut p, &f, &mut projection, a);
    let mut random = 7u64;
    for revision in 2..150 {
        f.cursor.revision = revision;
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
        let index = (random as usize) % f.cells.len();
        f.cells[index].text = char::from(b'a' + (revision % 26) as u8).to_string();
        if revision % 11 == 0 {
            f.scroll(1).unwrap();
        }
        if revision % 13 == 0 {
            f.metadata.title = format!("title {revision}");
        }
        if revision % 17 == 0 {
            f.cells.fill(Cell {
                text: format!("{revision}"),
                ..Cell::default()
            });
        }
        let full = Packet::Snapshot(f.snapshot()).encode().unwrap().len();
        let packet = deliver(&mut p, &f, &mut projection, a);
        assert!(packet.encode().unwrap().len() <= full);
    }
}

#[test]
fn binary_publisher_selects_by_its_own_size_and_retains_exact_bytes_until_ack() {
    let mut previous = frame(1, 80);
    for index in (0..80).step_by(2) {
        previous.cells[index].text = "A".into();
    }
    let mut next = previous.clone();
    next.cursor.revision += 1;
    next.cells.fill(Cell::default());
    for encoding in [ScreenEncoding::Json, ScreenEncoding::Binary] {
        let mut p = ScreenPublisher::with_encoding(encoding);
        let mut projection = ScreenProjection::default();
        let a = projection.attach(previous.cursor.epoch.clone(), 1).unwrap();
        deliver(&mut p, &previous, &mut projection, a);
        let packet = p.prepare(next.clone()).unwrap().unwrap().clone();
        assert!(match encoding {
            ScreenEncoding::Json => matches!(packet, Packet::Snapshot(_)),
            ScreenEncoding::Binary => matches!(packet, Packet::Delta(_)),
        });
        let bytes = p.pending_bytes().unwrap().unwrap();
        assert_eq!(p.pending_bytes().unwrap().unwrap(), bytes);
        assert!(
            bytes.len()
                <= encoding
                    .encode(&Packet::Snapshot(next.snapshot()))
                    .unwrap()
                    .len()
        );
        projection
            .install(a, encoding.decode(&bytes).unwrap())
            .unwrap();
        assert_eq!(projection.frame(), Some(&next));
        p.acknowledge(&next.cursor).unwrap();
        p.reset();
        assert_eq!(p.encoding(), encoding);
        assert!(p.pending_bytes().unwrap().is_none());
    }
}
