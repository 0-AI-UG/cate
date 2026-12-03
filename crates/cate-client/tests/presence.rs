use cate_client::{PresenceProjection, PresenceProjectionError};
use cate_model::{EpochId, PanelId};
use cate_protocol::{
    ClientFeature,
    presence_rpc::{Attention, PresenceCursor, PresenceEntry, PresenceSnapshot},
};
use std::collections::BTreeSet;
fn snapshot() -> PresenceSnapshot {
    PresenceSnapshot {
        cursor: PresenceCursor {
            epoch: EpochId::new("epoch").unwrap(),
            revision: 1,
        },
        connection: 9,
        local_device: "9".repeat(64),
        observed_at_ms: 100,
        entries: vec![PresenceEntry {
            connection: 1,
            device: "a".repeat(64),
            name: "device".into(),
            features: BTreeSet::from([ClientFeature::Canvas]),
            viewed: BTreeSet::from([PanelId::new("panel").unwrap()]),
            focused: Some(PanelId::new("panel").unwrap()),
            attention: Attention::Active,
            last_activity_ms: Some(50),
        }],
    }
}
#[test]
fn presence_is_ephemeral_generation_scoped_and_accepts_replaceable_revisions() {
    let mut projection = PresenceProjection::default();
    let old = projection.attach().unwrap();
    let first = snapshot();
    assert!(projection.install(old, first.clone()).unwrap());
    assert_eq!(projection.activity_age_ms(1, 25), Some(75));
    let mut newer = first.clone();
    newer.cursor.revision = 5;
    newer.observed_at_ms = 200;
    newer.entries[0].attention = Attention::Away;
    projection.install(old, newer.clone()).unwrap();
    let mut idle = newer.clone();
    idle.observed_at_ms = 250;
    projection.install(old, idle.clone()).unwrap();
    assert_eq!(projection.activity_age_ms(1, 0), Some(200));
    let current = projection.attach().unwrap();
    assert!(projection.snapshot().is_none());
    assert!(!projection.install(old, first.clone()).unwrap());
    projection.disconnect(old);
    let mut restarted = first;
    restarted.cursor.epoch = EpochId::new("new-runtime").unwrap();
    assert!(projection.install(current, restarted).unwrap());
    projection.disconnect(current);
    assert!(projection.snapshot().is_none());
    assert!(projection.cursor().is_none());
    assert!(!projection.install(current, idle).unwrap());
}
#[test]
fn invalid_presence_snapshots_cannot_partially_replace_online_state() {
    let first = snapshot();
    for mode in 0..13 {
        let mut projection = PresenceProjection::default();
        let attachment = projection.attach().unwrap();
        projection.install(attachment, first.clone()).unwrap();
        let mut next = first.clone();
        next.cursor.revision = 2;
        next.observed_at_ms = 200;
        match mode {
            0 => next.entries.push(next.entries[0].clone()),
            1 => next.entries[0].last_activity_ms = Some(201),
            2 => next.entries[0].focused = Some(PanelId::new("not-viewed").unwrap()),
            3 => next.connection = 10,
            4 => next.entries[0].device = "b".repeat(64),
            5 => next.cursor.epoch = EpochId::new("other").unwrap(),
            6 => next.cursor.revision = 0,
            7 => next.entries[0].last_activity_ms = None,
            8 => {
                next.cursor.revision = 1;
                next.entries[0].attention = Attention::Away;
            }
            9 => next.observed_at_ms = 99,
            10 => next.local_device = "invalid".into(),
            11 => next.local_device = "7".repeat(64),
            12 => next.entries[0].connection = next.connection,
            _ => unreachable!(),
        }
        assert_eq!(
            projection.install(attachment, next),
            Err(PresenceProjectionError::InvalidSnapshot),
            "mode {mode}"
        );
        assert_eq!(projection.snapshot(), Some(&first));
    }
}
