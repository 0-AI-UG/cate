use cate_client::ScreenProjection;
use cate_model::EpochId;
use cate_protocol::terminal_screen::*;
fn frame() -> Frame {
    Frame {
        cursor: Cursor {
            viewport: 0,
            epoch: EpochId::new("epoch").unwrap(),
            terminal: 3,
            revision: 1,
        },
        size: Size {
            rows: 2,
            cols: 3,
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
        cells: vec![Cell::default(); 6],
    }
}
fn delta(frame: &Frame) -> Delta {
    Delta {
        format: FORMAT,
        from: frame.cursor.clone(),
        to: Cursor {
            revision: 2,
            ..frame.cursor.clone()
        },
        scroll: 0,
        metadata: MetadataPatch::default(),
        patches: vec![Patch {
            start: 0,
            cells: vec![Run {
                count: 1,
                cell: Cell {
                    text: "A".into(),
                    ..Cell::default()
                },
            }],
        }],
    }
}
#[test]
fn exact_retries_are_harmless_and_conflicting_equal_cursors_never_replace_state() {
    let mut p = ScreenProjection::default();
    let f = frame();
    let a = p.attach(f.cursor.epoch.clone(), 3).unwrap();
    let packet = Packet::Snapshot(f.snapshot());
    assert!(p.install(a, packet.clone()).unwrap());
    assert!(!p.install(a, packet).unwrap());
    let d = delta(&f);
    assert!(p.install(a, Packet::Delta(d.clone())).unwrap());
    assert!(!p.install(a, Packet::Delta(d.clone())).unwrap());
    let before = p.frame().unwrap().clone();
    let mut bad = d;
    bad.patches[0].cells[0].cell.text = "B".into();
    assert_eq!(p.install(a, Packet::Delta(bad)), Err(ScreenError::Conflict));
    assert_eq!(p.frame(), Some(&before));
    let mut bad = before.clone();
    bad.cells[0].text = "B".into();
    assert_eq!(
        p.install(a, Packet::Snapshot(bad.snapshot())),
        Err(ScreenError::Conflict)
    );
    assert_eq!(p.frame(), Some(&before));
}
#[test]
fn malformed_delta_wrong_base_and_cross_epoch_binding_leave_the_live_grid_unchanged() {
    let mut p = ScreenProjection::default();
    let f = frame();
    let a = p.attach(f.cursor.epoch.clone(), 3).unwrap();
    p.install(a, Packet::Snapshot(f.snapshot())).unwrap();
    for case in 0..4 {
        let mut d = delta(&f);
        match case {
            0 => d.from.revision = 0,
            1 => d.patches[0].start = 6,
            2 => d.to.epoch = EpochId::new("other").unwrap(),
            _ => d.to.terminal = 4,
        };
        assert!(p.install(a, Packet::Delta(d)).is_err());
        assert_eq!(p.frame(), Some(&f));
    }
}
#[test]
fn reconnect_discards_baseline_and_retired_attachments_cannot_deliver_or_disconnect_new_state() {
    let mut p = ScreenProjection::default();
    let f = frame();
    let old = p.attach(f.cursor.epoch.clone(), 3).unwrap();
    p.install(old, Packet::Snapshot(f.snapshot())).unwrap();
    p.disconnect(old);
    assert!(p.frame().is_none());
    let new = p.attach(f.cursor.epoch.clone(), 3).unwrap();
    assert_eq!(
        p.install(new, Packet::Delta(delta(&f))),
        Err(ScreenError::BaseMismatch)
    );
    assert!(!p.install(old, Packet::Snapshot(f.snapshot())).unwrap());
    p.install(new, Packet::Snapshot(f.snapshot())).unwrap();
    p.disconnect(old);
    assert_eq!(p.frame(), Some(&f));
}
