use super::*;
use cate_test_support::TestRun;
use rustix::process::{Signal, getpid, kill_process};
use std::{
    env,
    os::unix::{fs::PermissionsExt, process::ExitStatusExt},
    process::Command,
};

const CRASH_BOUNDARY: &str = "CATE_TEST_REPLACEMENT_CRASH_BOUNDARY";
const CRASH_ROOT: &str = "CATE_TEST_REPLACEMENT_CRASH_ROOT";
const PREVIOUS: &[u8] = b"text on disk\n";
const INTENDED: &[u8] = b"text on disk\nand the text of the save\n";

pub(in super::super) fn boundary(name: &str) {
    if env::var(CRASH_BOUNDARY).as_deref() == Ok(name) {
        kill_process(getpid(), Signal::KILL).unwrap();
        // The signal may reach another thread first. This one must not go on:
        // unwinding would remove what the killed writer leaves behind.
        loop {
            std::thread::park();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Replace,
    Create,
    CreateParents,
}

impl Kind {
    fn path(self) -> &'static Path {
        Path::new(match self {
            Self::Replace | Self::Create => "file",
            Self::CreateParents => "new/nested/file",
        })
    }
}

#[test]
#[ignore = "subprocess ended by the crash tests"]
fn replacement_crash_child() {
    let root = PathBuf::from(env::var_os(CRASH_ROOT).unwrap());
    let plan: FileReplacement =
        serde_json::from_slice(&fs::read(root.join("../plan")).unwrap()).unwrap();
    let writer = ConfinedFileWriter::open(&root).unwrap();
    writer.stage(&plan, INTENDED).unwrap();
    writer.publish(&plan).unwrap();
    writer.cleanup(&plan, true).unwrap();
}

struct Crash {
    _run: TestRun,
    root: PathBuf,
    writer: ConfinedFileWriter,
    plan: FileReplacement,
}

impl Crash {
    fn at(kind: Kind, boundary: &str) -> Self {
        let run = TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap().join("workspace");
        fs::create_dir(&root).unwrap();
        let writer = ConfinedFileWriter::open(&root).unwrap();
        let previous = FileContentVersion::of(PREVIOUS);
        let intended = FileContentVersion::of(INTENDED);
        let path = kind.path();
        let plan = match kind {
            Kind::Replace => {
                fs::write(root.join(path), PREVIOUS).unwrap();
                writer.prepare(path, previous, intended)
            }
            Kind::Create => writer.prepare_recreate(path, previous, intended),
            Kind::CreateParents => writer.prepare_recreate_with_parents(path, previous, intended),
        }
        .unwrap();
        fs::write(root.join("../plan"), serde_json::to_vec(&plan).unwrap()).unwrap();
        let output = Command::new(env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "confined_directory::replacement::recovery::tests::replacement_crash_child",
                "--nocapture",
            ])
            .env(CRASH_ROOT, &root)
            .env(CRASH_BOUNDARY, boundary)
            .output()
            .unwrap();
        assert_eq!(
            output.status.signal(),
            Some(Signal::KILL.as_raw()),
            "{kind:?} {boundary}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Self {
            _run: run,
            root,
            writer,
            plan,
        }
    }

    fn path(&self) -> PathBuf {
        self.root.join(self.plan.path())
    }

    fn stage(&self) -> PathBuf {
        self.root.join(self.plan.staging_path())
    }

    fn settle(&self) -> Option<(u64, u64)> {
        self.writer.settle(&self.plan).unwrap()
    }

    fn discard(&self) -> io::Result<()> {
        self.writer.discard_settled(&self.plan, INTENDED)
    }
}

const BEFORE: [&str; 6] = [
    "directory-created",
    "marker-created",
    "marker-written",
    "replacement-created",
    "replacement-written",
    "staged",
];
const AFTER: [&str; 3] = ["published", "replacement-removed", "marker-removed"];

#[test]
fn a_writer_killed_at_any_step_leaves_the_old_file_or_the_intended_one() {
    for kind in [Kind::Replace, Kind::Create, Kind::CreateParents] {
        let tree: &[&str] = if kind == Kind::CreateParents {
            &["tree-created", "tree-without-file"]
        } else {
            &[]
        };
        for step in BEFORE.iter().chain(tree).chain(&AFTER).copied() {
            let crash = Crash::at(kind, step);
            let published = AFTER.contains(&step);
            let before = fs::read(crash.path()).ok();
            let expected = if published {
                Some(INTENDED)
            } else {
                (kind == Kind::Replace).then_some(PREVIOUS)
            };
            assert_eq!(before.as_deref(), expected, "{kind:?} {step}");

            let settled = crash.settle();
            assert_eq!(settled.is_some(), published, "{kind:?} {step}");
            if let Some(found) = settled {
                assert_eq!(found, identity(&fs::metadata(crash.path()).unwrap()));
            }
            crash
                .discard()
                .unwrap_or_else(|error| panic!("{kind:?} {step}: {error}"));
            assert!(!crash.stage().exists(), "{kind:?} {step}");
            assert_eq!(fs::read(crash.path()).ok(), before, "{kind:?} {step}");
            assert_eq!(
                crash.root.join("new").exists(),
                published && kind == Kind::CreateParents,
                "{kind:?} {step}"
            );
            assert_eq!(crash.settle(), settled, "{kind:?} {step}");
        }
    }
}

#[test]
fn staged_files_that_were_cut_off_do_not_keep_a_save_undecided() {
    for (step, name) in [
        ("marker-written", MARKER),
        ("replacement-written", REPLACEMENT),
    ] {
        for empty in [true, false] {
            let crash = Crash::at(Kind::Replace, step);
            let staged = crash.stage().join(name);
            let length = fs::metadata(&staged).unwrap().len();
            File::options()
                .write(true)
                .open(&staged)
                .unwrap()
                .set_len(if empty { 0 } else { length / 2 })
                .unwrap();
            assert_eq!(crash.settle(), None);
            crash.discard().unwrap();
            assert!(!crash.stage().exists());
            assert_eq!(fs::read(crash.path()).unwrap(), PREVIOUS);
        }
    }
}

#[test]
fn a_change_after_the_crash_is_neither_a_save_nor_overwritten() {
    for step in ["marker-created", "staged", "published"] {
        let crash = Crash::at(Kind::Replace, step);
        let other = crash.root.join("other");
        fs::write(&other, b"someone else's text").unwrap();
        fs::rename(&other, crash.path()).unwrap();
        assert_eq!(crash.settle(), None, "{step}");
        crash.discard().unwrap();
        assert!(!crash.stage().exists(), "{step}");
        assert_eq!(fs::read(crash.path()).unwrap(), b"someone else's text");

        let crash = Crash::at(Kind::Replace, step);
        fs::remove_file(crash.path()).unwrap();
        assert_eq!(crash.settle(), None, "{step}");
        assert!(!crash.path().exists(), "{step}");
    }
    // A lost staging directory says nothing about the file itself.
    let crash = Crash::at(Kind::Replace, "published");
    fs::remove_dir_all(crash.stage()).unwrap();
    assert!(crash.settle().is_some());
    crash.discard().unwrap();
}

#[test]
fn a_replaced_folder_does_not_keep_a_save_undecided() {
    let run = TestRun::new().unwrap();
    let root = run.root().canonicalize().unwrap();
    fs::create_dir(root.join("folder")).unwrap();
    fs::write(root.join("folder/file"), PREVIOUS).unwrap();
    let writer = ConfinedFileWriter::open(&root).unwrap();
    let plan = writer
        .prepare(
            Path::new("folder/file"),
            FileContentVersion::of(PREVIOUS),
            FileContentVersion::of(INTENDED),
        )
        .unwrap();
    writer.stage(&plan, INTENDED).unwrap();
    fs::rename(root.join("folder"), root.join("moved")).unwrap();
    assert_eq!(writer.settle(&plan).unwrap(), None);
    std::os::unix::fs::symlink("moved", root.join("folder")).unwrap();
    assert_eq!(writer.settle(&plan).unwrap(), None);
    fs::remove_file(root.join("folder")).unwrap();
    fs::create_dir(root.join("folder")).unwrap();
    fs::write(root.join("folder/file"), PREVIOUS).unwrap();
    assert_eq!(writer.settle(&plan).unwrap(), None);
    // The staging directory moved away with the old folder and stays there.
    assert!(writer.discard_settled(&plan, INTENDED).is_err());
    assert_eq!(fs::read(root.join("moved/file")).unwrap(), PREVIOUS);
}

#[test]
fn a_displaced_change_returns_to_its_path_as_an_outside_change() {
    let crash = Crash::at(Kind::Replace, "published");
    // The file was open elsewhere and written to around the exchange.
    let displaced = crash.stage().join(REPLACEMENT);
    fs::write(&displaced, b"unseen").unwrap();
    assert_eq!(crash.settle(), None);
    assert_eq!(fs::read(crash.path()).unwrap(), b"unseen");
    assert_eq!(fs::read(&displaced).unwrap(), INTENDED);
    assert_eq!(crash.settle(), None);
    crash.discard().unwrap();
    assert!(!crash.stage().exists());

    // With another change at the path, both stay.
    let crash = Crash::at(Kind::Replace, "published");
    let displaced = crash.stage().join(REPLACEMENT);
    fs::write(&displaced, b"unseen").unwrap();
    fs::write(crash.path(), b"newer").unwrap();
    assert_eq!(crash.settle(), None);
    assert!(crash.discard().is_err());
    assert_eq!(fs::read(crash.path()).unwrap(), b"newer");
    assert_eq!(fs::read(&displaced).unwrap(), b"unseen");
}

#[test]
fn discarding_keeps_what_the_save_did_not_write() {
    for (name, bytes) in [
        (REPLACEMENT, b"not ours".as_slice()),
        (MARKER, b"not ours"),
        ("another", b"not ours"),
    ] {
        let crash = Crash::at(Kind::Replace, "replacement-written");
        fs::write(crash.stage().join(name), bytes).unwrap();
        assert!(crash.discard().is_err(), "{name}");
        assert_eq!(fs::read(crash.stage().join(name)).unwrap(), bytes);
    }
    let crash = Crash::at(Kind::Replace, "staged");
    fs::set_permissions(crash.stage(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(crash.discard().is_err());
    assert!(crash.stage().join(REPLACEMENT).exists());
}
