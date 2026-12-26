use super::*;
use cate_model::{CanvasId, DockId, NodeId, Panel, Rect};

fn id(name: &str) -> PanelId {
    PanelId::new(name).unwrap()
}
fn ids(names: &[&str]) -> Vec<PanelId> {
    names.iter().map(|name| id(name)).collect()
}
fn window() -> WindowId {
    WindowId::new("detached").unwrap()
}
fn apply(document: &mut Document, operation: Operation) {
    document
        .apply_batch(
            &Batch {
                operations: vec![operation],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
}
fn create(document: &mut Document, name: &str, kind: PanelKind, target: PlacementTarget) {
    let panel = Panel {
        kind,
        title: name.into(),
        canvas: (kind == PanelKind::Canvas).then(|| CanvasId::new(name).unwrap()),
        worktree: None,
        fields: Default::default(),
    };
    apply(
        document,
        Operation::CreatePanel {
            id: id(name),
            panel,
            target,
        },
    );
}
fn on_canvas(canvas: &str, name: &str) -> PlacementTarget {
    PlacementTarget::CanvasNode {
        canvas: CanvasId::new(canvas).unwrap(),
        node: NodeId::new(name).unwrap(),
        stack: DockId::new(format!("stack-{name}")).unwrap(),
        rect: Rect {
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height: 300.0,
        },
    }
}

/// The main window: an Editor `file`, a Terminal `shell`, a canvas `plan`
/// with a Terminal `build`. The detached window: a canvas `side` with a
/// Terminal `watch`, beside a Terminal `logs`.
fn document() -> Document {
    let mut document = Document::default();
    let main = || PlacementTarget::window(WindowId::main());
    create(&mut document, "file", PanelKind::Editor, main());
    create(&mut document, "shell", PanelKind::Terminal, main());
    create(&mut document, "plan", PanelKind::Canvas, main());
    create(
        &mut document,
        "build",
        PanelKind::Terminal,
        on_canvas("plan", "build"),
    );
    create(
        &mut document,
        "side",
        PanelKind::Canvas,
        PlacementTarget::window(window()),
    );
    create(
        &mut document,
        "watch",
        PanelKind::Terminal,
        on_canvas("side", "watch"),
    );
    create(
        &mut document,
        "logs",
        PanelKind::Terminal,
        PlacementTarget::window(window()),
    );
    document
}

#[test]
fn a_close_removes_the_panels_on_its_canvases_but_not_the_moved_ones() {
    let document = document();
    let close = |names: &[&str], moves: &Moves| {
        removal(&document, &Target::Panels(ids(names)), moves).unwrap()
    };
    let none = Moves::new();
    assert_eq!(
        close(&["plan", "file"], &none).roots,
        ids(&["plan", "file"])
    );
    assert_eq!(
        close(&["plan", "file"], &none).removed,
        ids(&["plan", "file", "build"])
    );
    // Close All Panels names the canvas and what is on it: one removal each.
    assert_eq!(close(&["build", "plan"], &none).roots, ids(&["plan"]));
    assert_eq!(
        close(&["build", "plan"], &none).removed,
        ids(&["build", "plan"])
    );
    let moves = vec![(id("build"), on_canvas("side", "moved"))];
    assert_eq!(close(&["plan"], &moves).removed, ids(&["plan"]));
    assert_eq!(
        removal(&document, &Target::Panels(ids(&["gone"])), &none),
        None
    );
}

#[test]
fn a_window_closes_every_panel_in_it_and_the_question_counts_them() {
    let mut document = document();
    let target = Target::Window(window());
    let left = removal(&document, &target, &Moves::new()).unwrap();
    assert_eq!(left.removed, ids(&["logs", "side", "watch"]));
    assert_eq!(
        close_message(&document, &target, &left),
        ("Close this window and its 3 panels?".into(), true)
    );
    apply(&mut document, Operation::RemovePanel { id: id("side") });
    let left = removal(&document, &target, &Moves::new()).unwrap();
    assert_eq!(
        close_message(&document, &target, &left),
        ("Close this window and its 1 panel?".into(), true)
    );
    apply(&mut document, Operation::RemovePanel { id: id("logs") });
    assert_eq!(removal(&document, &target, &Moves::new()), None);
}

#[test]
fn a_close_counts_what_is_on_its_canvases_and_not_what_is_gone() {
    let mut document = document();
    let message = |document: &Document, names: &[&str], moves: &Moves| {
        let target = Target::Panels(ids(names));
        let left = removal(document, &target, moves).unwrap();
        close_message(document, &target, &left)
    };
    let none = Moves::new();
    assert_eq!(
        message(&document, &["file", "plan", "gone"], &none),
        ("Close 3 panels?".into(), true)
    );
    // One panel asks only for its own work.
    assert!(!message(&document, &["file"], &none).1);
    assert!(!message(&document, &["file", "gone"], &none).1);
    // A canvas always asks, also an empty one.
    assert_eq!(
        message(&document, &["plan"], &none),
        ("Close this canvas and its 1 panel?".into(), true)
    );
    let moves = vec![(id("build"), on_canvas("side", "moved"))];
    let empty = ("Close this canvas?".to_owned(), true);
    assert_eq!(message(&document, &["plan"], &moves), empty);
    apply(&mut document, Operation::RemovePanel { id: id("build") });
    assert_eq!(message(&document, &["plan"], &none), empty);
}

fn blocker(panel: &str, work: ClosingWork, stamp: &str) -> CloseBlocker {
    CloseBlocker {
        panel: id(panel),
        work,
        stamp: stamp.into(),
    }
}

fn program(panel: &str, stamp: &str) -> CloseBlocker {
    blocker(
        panel,
        ClosingWork::Program {
            name: None,
            agent: None,
        },
        stamp,
    )
}

fn labels(question: &Question) -> Vec<&'static str> {
    question.buttons.iter().map(|(label, _)| *label).collect()
}

#[test]
fn one_question_names_all_work_and_offers_saving_only_where_something_can_be_saved() {
    let ask = |blockers: &[CloseBlocker]| work_question("Close 4 panels?".into(), blockers);
    let file = |panel| blocker(panel, ClosingWork::UnsavedFile, "text");
    // Programs are named first, whatever order the panels come in.
    let both = ask(&[file("b"), program("a", "1"), file("d"), program("c", "1")]);
    assert_eq!(both.message, "Close 4 panels?");
    assert_eq!(
        both.detail.as_deref(),
        Some("Open work: 2 running programs and 2 editors with unsaved edits.")
    );
    assert_eq!(
        both.buttons,
        [
            ("Save and Close", Some(Answer::Save)),
            ("Close Without Saving", Some(Answer::Discard)),
            ("Cancel", None),
        ]
    );
    let programs = ask(&[program("a", "1")]);
    assert_eq!(
        programs.detail.as_deref(),
        Some("Open work: 1 running program.")
    );
    assert_eq!(labels(&programs), ["Close", "Cancel"]);
    // Enter alone ends no program.
    assert_eq!(programs.level, PromptLevel::Critical);
    let nothing = ask(&[]);
    assert_eq!(
        (nothing.detail.as_deref(), nothing.level),
        (None, PromptLevel::Info)
    );
    assert_eq!(labels(&nothing), ["OK", "Cancel"]);
}

#[test]
fn an_answer_does_not_cover_work_that_started_after_it() {
    let agreed = [
        discarded(program("a", "vim")),
        discarded(program("b", "vim")),
    ]
    .into();
    let now = vec![
        program("a", "vim"),
        program("b", "cargo"),
        program("c", "vim"),
    ];
    let started = newer(now, &agreed);
    assert_eq!(started, [program("b", "cargo"), program("c", "vim")]);
    assert!(newer(vec![program("b", "vim")], &agreed).is_empty());
}

#[test]
fn losses_name_the_work_for_the_question_of_someone_else() {
    assert_eq!(Losses::of(Vec::new()), Losses::default());
    assert_eq!(
        Losses::of(vec![program("a", "vim")]),
        Losses {
            lost: Some("1 running program".into()),
            discard: [(id("a"), Discard::Work("vim".into()))].into(),
        }
    );
}

fn edits(
    document: &Document,
    target: &Target,
    moves: &Moves,
    discard: &[&str],
    finished: &[&str],
    recover: bool,
) -> (Vec<Operation>, usize) {
    let left = removal(document, target, moves).unwrap();
    let discard = discard
        .iter()
        .map(|name| (id(name), Discard::Work("work".into())))
        .collect();
    let batch = batch(
        document,
        target,
        &left,
        moves,
        discard,
        |panel| finished.contains(&panel.as_str()),
        recover,
    );
    (batch.operations, batch.discard.len())
}

#[test]
fn one_removal_takes_every_panel_and_carries_every_answer() {
    let document = document();
    let remove = |name: &str| Operation::RemovePanel { id: id(name) };
    let target = Target::Panels(ids(&["file", "plan", "shell"]));
    let moves = vec![(id("build"), on_canvas("side", "moved"))];
    assert_eq!(
        edits(&document, &target, &moves, &["file"], &["shell"], true),
        (
            vec![
                Operation::MovePanel {
                    id: id("build"),
                    target: on_canvas("side", "moved"),
                },
                remove("file"),
                remove("plan"),
                remove("shell"),
            ],
            1
        )
    );
    // Alone, a finished terminal keeps its last screen for Undo, until the
    // runtime refuses that.
    let shell = Target::Panels(ids(&["shell"]));
    let alone = |finished: &[&str], recover| {
        edits(&document, &shell, &Moves::new(), &[], finished, recover)
    };
    let kept = Operation::CloseRecoverableTerminal { id: id("shell") };
    assert_eq!(alone(&["shell"], true), (vec![kept], 0));
    assert_eq!(alone(&["shell"], false), (vec![remove("shell")], 0));
    assert_eq!(alone(&[], true), (vec![remove("shell")], 0));
}

#[test]
fn a_window_is_restorable_only_while_nothing_in_it_is_lost() {
    let document = document();
    let target = Target::Window(window());
    let close = |discard: &[&str], finished: &[&str], recover| {
        edits(
            &document,
            &target,
            &Moves::new(),
            discard,
            finished,
            recover,
        )
    };
    let kept = (
        vec![Operation::CloseRecoverableWindow { window: window() }],
        0,
    );
    let closed = |answers| (vec![Operation::CloseWindow { window: window() }], answers);
    assert_eq!(close(&[], &["watch", "logs"], true), kept);
    assert_eq!(close(&[], &["watch", "logs"], false), closed(0));
    assert_eq!(close(&[], &["watch"], true), closed(0));
    assert_eq!(close(&["logs"], &["watch"], true), closed(1));
}
