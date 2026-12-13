//! A real runtime killed while it writes the file of a save.

use super::typing_after_save::{draft, editor};
use super::*;
use crate::native_ui::editor::{EditorAction, EditorSnapshot};
use std::{collections::BTreeSet, path::PathBuf, thread};

/// Large enough that writing the file takes a while.
const LINES: usize = 1_500;
const LINE: &str = "a line of the file on disk\n";
const TYPED: &str = "the text of the save\n";
const LATER: &str = "typed after the crash\n";

/// What the killed runtime left in the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Left {
    Nothing,
    PartOfTheNewText,
    AllOfTheNewText,
    TheOldFile,
}

struct Writing {
    root: PathBuf,
    original: u64,
    whole: u64,
}

impl Writing {
    fn stage(&self) -> Option<PathBuf> {
        fs::read_dir(&self.root)
            .ok()?
            .filter_map(|entry| Some(entry.ok()?.path()))
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(".cate-save-"))
            })
    }

    fn published(&self) -> bool {
        inode(&self.root.join("notes.txt")).is_some_and(|found| found != self.original)
    }

    fn left(&self) -> Left {
        let Some(stage) = self.stage() else {
            return Left::Nothing;
        };
        if self.published() {
            return Left::TheOldFile;
        }
        match fs::metadata(stage.join("replacement")) {
            Ok(file) if file.len() == self.whole => Left::AllOfTheNewText,
            _ => Left::PartOfTheNewText,
        }
    }
}

fn inode(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).ok().map(|file| file.ino())
}

/// When the watching thread ends the runtime.
type Moment = (&'static str, fn(&Writing) -> bool);

const MOMENTS: [Moment; 5] = [
    ("staging begins", |writing| writing.stage().is_some()),
    ("the save is described", |writing| {
        writing.stage().is_some_and(|stage| {
            fs::metadata(stage.join("plan.json")).is_ok_and(|file| file.len() > 0)
        })
    }),
    ("the new text is being written", |writing| {
        writing
            .stage()
            .is_some_and(|stage| stage.join("replacement").exists())
    }),
    ("the new text is written", |writing| {
        writing.left() == Left::AllOfTheNewText
    }),
    ("the file is replaced", Writing::published),
];

/// A workspace whose runtime was killed during a save, with its Editor.
struct Killed {
    workspace: Workspace,
    client: LocalReconnectSession,
    files: FilesSession,
    id: u64,
    path: PathBuf,
    base: String,
    shown: String,
    writing: Writing,
}

impl Killed {
    async fn when(moment: &'static str, reached: fn(&Writing) -> bool) -> Self {
        let base = LINE.repeat(LINES);
        let shown = format!("{base}{TYPED}");
        let mut workspace = Workspace::start(&[("notes.txt", base.as_bytes())]).await;
        let path = workspace.paths.workspace().join("notes.txt");
        let (mut client, mut files) = workspace.open(true).await;
        let mut generation = 0;
        files.open_canvas_at(&mut client, file("notes.txt"), None, &mut generation);
        let (id, view) = editor(&mut files, &mut client, "the opened file", |view| {
            view.draft_basis.is_some()
        })
        .await;
        let basis = view.draft_basis.clone().unwrap();
        files.draft(id, &draft(1, &basis, &shown, None));
        let (_, view) = editor(&mut files, &mut client, "the typed text", |view| {
            !view.unsent && view.dirty
        })
        .await;

        let pid = Pid::from_raw(workspace.runtime.id().try_into().unwrap()).unwrap();
        let writing = Writing {
            root: workspace.paths.workspace().to_owned(),
            original: inode(&path).unwrap(),
            whole: shown.len() as u64,
        };
        let killer = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            while !reached(&writing) {
                assert!(std::time::Instant::now() < deadline, "never: {moment}");
            }
            kill_process(pid, Signal::KILL).unwrap();
            writing
        });
        let save = view.observe_save(1, shown.as_str().into()).unwrap();
        files.editor_action(&mut client, id, EditorAction::Save(save), &mut generation);
        while !killer.is_finished() {
            files.reconcile(&mut client);
            let _ = timeout(Duration::from_millis(20), client.step()).await;
        }
        let writing = killer.join().unwrap();
        let _ = workspace.runtime.wait().await;
        client.stop();
        files.reconcile(&mut client);
        Self {
            workspace,
            client,
            files,
            id,
            path,
            base,
            shown,
            writing,
        }
    }

    fn found(&self) -> String {
        fs::read_to_string(&self.path).unwrap()
    }

    async fn editor(
        &mut self,
        what: &str,
        ready: impl Fn(&EditorSnapshot) -> bool,
    ) -> Arc<EditorSnapshot> {
        editor(&mut self.files, &mut self.client, what, ready)
            .await
            .1
    }

    fn act(&mut self, action: EditorAction) {
        self.files
            .editor_action(&mut self.client, self.id, action, &mut 0);
    }

    async fn restart(&mut self) {
        self.workspace.restart().await;
        self.client.retry().unwrap();
    }
}

#[tokio::test]
async fn retry_saves_after_the_runtime_is_killed_at_any_step_of_the_write() {
    let mut seen = BTreeSet::new();
    for (moment, reached) in MOMENTS.into_iter().cycle().take(MOMENTS.len() * 2) {
        let mut killed = Killed::when(moment, reached).await;
        let left = killed.writing.left();
        let published = killed.writing.published();
        seen.insert(left);
        let found = killed.found();
        // `assert!` because a failure would print the whole file.
        assert!(
            found
                == if published {
                    &*killed.shown
                } else {
                    &*killed.base
                }
        );

        killed.restart().await;
        let view = killed
            .editor("the interrupted save", |view| {
                view.save_reconciliation.is_some() || view.save_source.is_some()
            })
            .await;
        assert!(view.text.as_deref() == Some(&*killed.shown), "{moment}");
        // Nothing is written until the person asks again.
        assert!(killed.found() == found, "{moment}");
        if let Some(observed) = view.save_reconciliation.clone() {
            killed.act(EditorAction::ReconcileSave(observed));
        } else {
            // The runtime finished the save before the signal arrived.
            assert!(published && !view.dirty, "{moment}");
        }
        let view = killed
            .editor("the saved text", |view| {
                !view.dirty && !view.unsent && view.save_reconciliation.is_none()
            })
            .await;
        assert!(view.error.is_none() && !view.read_only, "{moment}");
        assert!(killed.found() == killed.shown, "{moment}");
        assert_eq!(killed.writing.stage(), None, "{moment} left {left:?}");

        let later = format!("{}{LATER}", killed.shown);
        let basis = view.draft_basis.clone().unwrap();
        killed
            .files
            .draft(killed.id, &draft(2, &basis, &later, None));
        killed.act(EditorAction::Save(
            view.observe_save(2, later.as_str().into()).unwrap(),
        ));
        killed
            .editor("the next save", |view| !view.dirty && !view.unsent)
            .await;
        assert!(killed.found() == later, "{moment}");
        killed.workspace.stop(killed.client).await;
    }
    // Otherwise the runs say nothing about a write that was cut off.
    assert!(
        seen.contains(&Left::PartOfTheNewText) && seen.contains(&Left::TheOldFile),
        "{seen:?}"
    );
}

#[tokio::test]
async fn an_outside_change_after_the_crash_stays_a_conflict() {
    const OUTSIDE: &str = "written by another program\n";
    for (moment, reached) in [MOMENTS[0], MOMENTS[2], MOMENTS[4]] {
        let mut killed = Killed::when(moment, reached).await;
        fs::write(&killed.path, OUTSIDE).unwrap();
        killed.restart().await;
        let view = killed
            .editor("the interrupted save", |view| {
                view.save_reconciliation.is_some() || view.resolution.is_some()
            })
            .await;
        if let Some(observed) = view.save_reconciliation.clone() {
            killed.act(EditorAction::ReconcileSave(observed));
        }
        let view = killed
            .editor("the conflict", |view| view.resolution.is_some())
            .await;
        assert!(view.conflict && view.dirty && !view.read_only, "{moment}");
        assert!(view.text.as_deref() == Some(&*killed.shown), "{moment}");
        assert_eq!(killed.found(), OUTSIDE, "{moment}");
        killed.workspace.stop(killed.client).await;
    }
}
