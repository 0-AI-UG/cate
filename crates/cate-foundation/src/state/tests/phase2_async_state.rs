use crate::{External, JsonStore, StoreError};
use cate_test_support::TestRun;
use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};
use std::{path::Path, sync::mpsc, thread, time::Duration};

const WAIT: Duration = Duration::from_secs(5);

struct PublicationGate {
    entered: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}

#[derive(Deserialize)]
struct Counter {
    count: u32,
    #[serde(skip)]
    gate: Option<PublicationGate>,
}

impl Serialize for Counter {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(gate) = &self.gate {
            gate.entered.send(()).unwrap();
            gate.release.recv_timeout(WAIT).unwrap();
        }
        let mut state = serializer.serialize_struct("Counter", 1)?;
        state.serialize_field("count", &self.count)?;
        state.end()
    }
}

fn store(path: &Path) -> JsonStore<Counter> {
    JsonStore::new(path, 64, |_| true).unwrap()
}

#[test]
fn an_external_revision_committed_during_staging_survives_the_older_writer() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("state.json");
    let mut writer = store(&path);
    assert!(writer.load_strict().unwrap().is_none());
    writer
        .save(&Counter {
            count: 0,
            gate: None,
        })
        .unwrap();
    let (entered, staged) = mpsc::channel();
    let (release, proceed) = mpsc::channel();
    let publishing = thread::spawn(move || {
        let attempt = writer.save(&Counter {
            count: 1,
            gate: Some(PublicationGate {
                entered,
                release: proceed,
            }),
        });
        (writer, attempt)
    });
    staged.recv_timeout(WAIT).unwrap();

    let mut external = store(&path);
    assert_eq!(external.load_strict().unwrap().unwrap().count, 0);
    external
        .save(&Counter {
            count: 2,
            gate: None,
        })
        .unwrap();
    assert_eq!(external.read_only().unwrap().unwrap().count, 2);
    release.send(()).unwrap();
    let (mut original, attempt) = publishing.join().unwrap();
    assert!(matches!(attempt, Err(StoreError::Conflict)));
    assert_eq!(original.load_strict().unwrap().unwrap().count, 2);
    assert_eq!(external.read_only().unwrap().unwrap().count, 2);
    assert_eq!(std::fs::read_dir(fixture.root()).unwrap().count(), 1);
}

#[test]
fn a_delayed_first_publication_observation_does_not_replace_the_second_value() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("state.json");
    let mut writer = store(&path);
    assert!(writer.load_strict().unwrap().is_none());
    writer
        .save(&Counter {
            count: 1,
            gate: None,
        })
        .unwrap();
    let (entered, staged) = mpsc::channel();
    let (release, proceed) = mpsc::channel();
    let publishing = thread::spawn(move || {
        writer
            .save(&Counter {
                count: 2,
                gate: Some(PublicationGate {
                    entered,
                    release: proceed,
                }),
            })
            .unwrap();
        writer
    });
    staged.recv_timeout(WAIT).unwrap();

    let observer = store(&path);
    assert_eq!(observer.read_only().unwrap().unwrap().count, 1);
    release.send(()).unwrap();
    let mut writer = publishing.join().unwrap();
    // The owner handles the queued wake after the publication mutex is available.
    assert_eq!(writer.quarantine_external().unwrap(), External::Unchanged);
    assert_eq!(writer.read_only().unwrap().unwrap().count, 2);
    assert_eq!(observer.read_only().unwrap().unwrap().count, 2);
    assert_eq!(std::fs::read_dir(fixture.root()).unwrap().count(), 1);
}
